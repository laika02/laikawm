//! Configuration: KDL text in, validated [`Config`] out, or one precise error.

mod effects;
mod keys;
mod parse;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use regex::Regex;
use wm_core::{Command, Direction, LayoutParams, WorkspaceId};

pub use effects::{
    Animation, Animations, Blur, Curve, Hook, LayerLook, Material, NightLight, NightMode,
    ScreenShader, Spring, Switch,
};
pub use keys::{Key, ModKey, Mods};

/// The configuration used when the user has none.
pub const DEFAULT: &str = include_str!("../../../config/default.kdl");

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Command(Command),
    /// Program and arguments. No shell is involved.
    Exec(Vec<String>),
    CloseWindow,
    EnterMode(String),
    ExitMode,
    ReloadConfig,
    /// Switches all displays on or off. Input switches them on again.
    PowerOutputs(bool),
    NightLight(NightMode),
    ScreenShader(Switch),
    /// Shows or hides the panel.
    Profiler(Switch),
    /// Whether the focused window gets the keys that are bound here, if it asked to.
    ToggleShortcutsInhibit,
    Quit {
        /// Ask on screen first.
        confirm: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bind {
    /// Performed in order.
    pub actions: Vec<Action>,
    /// Whether holding the key repeats the actions.
    pub repeat: bool,
    /// Whether it works while the session is locked.
    pub when_locked: bool,
    /// Whether subscribers are told how far a swipe has come.
    pub follow: bool,
}

pub type Binds = HashMap<Key, Bind>;

/// Things other than keys that can trigger actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    /// A touchpad swipe with this many fingers.
    Swipe(u32, Direction),
    LidClose,
    LidOpen,
}

/// How a pointing device behaves. `None` keeps the device's default.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pointer {
    pub tap: Option<bool>,
    pub tap_drag: Option<bool>,
    pub natural_scroll: Option<bool>,
    pub disable_while_typing: Option<bool>,
    pub middle_emulation: Option<bool>,
    pub left_handed: Option<bool>,
    /// From -1 to 1.
    pub accel_speed: Option<f64>,
    /// No acceleration: the pointer moves in proportion to the hand.
    pub flat: Option<bool>,
}

/// Wishes for one output. `None` leaves the choice to laikawm.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputConfig {
    /// Connector name, or "make model serial".
    pub name: String,
    pub enabled: bool,
    /// Pixels and, optionally, the refresh rate in Hz.
    pub mode: Option<(i32, i32, Option<f64>)>,
    pub scale: Option<f64>,
    pub position: Option<(i32, i32)>,
    /// Counter-clockwise, in degrees: 0, 90, 180 or 270.
    pub rotation: u32,
    pub vrr: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shadow {
    /// How far it reaches; 0 is none.
    pub radius: i32,
    pub focused: Color,
    pub unfocused: Color,
}

/// RGBA, each from 0 to 1.
pub type Color = [f32; 4];

#[derive(Debug, Clone, PartialEq)]
pub struct Keyboard {
    pub layout: String,
    pub variant: String,
    pub options: String,
    pub repeat_delay: i32,
    pub repeat_rate: i32,
}

#[derive(Debug, Clone)]
struct Match {
    app_id: Option<Regex>,
    title: Option<Regex>,
}

/// What matching window rules ask for. `None` leaves the usual behaviour.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RuleEffect {
    pub floating: Option<bool>,
    pub size: Option<(i32, i32)>,
    pub workspace: Option<WorkspaceId>,
    pub maximized: Option<bool>,
    pub fullscreen: Option<bool>,
    pub sticky: Option<bool>,
    pub border: Option<i32>,
    /// Instead of `border` while it floats.
    pub floating_border: Option<i32>,
    /// Its centre stays when it changes its own size while it floats.
    pub keep_centered: Option<bool>,
    pub opacity: Option<f64>,
    /// Whether to dim it while it has no focus.
    pub dim: Option<bool>,
    pub blur: Option<bool>,
    /// The name of one, or [`Material::NONE`].
    pub material: Option<String>,
    /// `true`: programs started from it take its place while they are open.
    /// `false`: it never takes the place of another.
    pub swallow: Option<bool>,
}

#[derive(Debug, Clone)]
struct Rule {
    /// The rule applies if any of these does.
    matches: Vec<Match>,
    effect: RuleEffect,
}

#[derive(Debug, Clone)]
pub struct Config {
    pub layout: LayoutParams,
    pub background: Color,
    pub border_width: i32,
    pub border_focused: Color,
    pub border_unfocused: Color,
    pub border_urgent: Color,
    pub corner_radius: i32,
    /// How much darker windows without focus are, from 0 to 1.
    pub dim_inactive: f64,
    pub shadow: Shadow,
    pub blur: Blur,
    pub materials: Vec<Material>,
    pub animations: Animations,
    pub night_light: NightLight,
    pub screen_shader: ScreenShader,
    pub hooks: Vec<Hook>,
    /// Whether to measure how long frames take.
    pub profiler: bool,
    /// Whether to draw the profiler panel on screen (`profiler on` vs `profiler counters`).
    pub profiler_panel: bool,
    layer_rules: Vec<effects::LayerRule>,
    pub tab_bar_height: i32,
    pub tab_active: Color,
    pub tab_inactive: Color,
    pub focus_follows_mouse: bool,
    pub focus_crosses_outputs: bool,
    pub fresh_workspace_at_end: bool,
    /// How far fingers go to pull in a whole workspace, in the touchpad's units.
    pub workspace_distance: f64,
    /// How fast swipes move things at most, in whole ways per second.
    pub swipe_speed_limit: Option<f64>,
    pub mod_key: ModKey,
    pub keyboard: Keyboard,
    pub touchpad: Pointer,
    pub mouse: Pointer,
    pub outputs: Vec<OutputConfig>,
    pub cursor_theme: Option<String>,
    pub cursor_size: Option<u32>,
    /// Added to the environment of programs laikawm starts.
    pub environment: Vec<(String, String)>,
    /// Draw frames before the last is on the screen if the GPU falls behind.
    pub draw_ahead: bool,
    /// Run xwayland-satellite when an X11 program connects.
    pub xwayland: bool,
    pub startup: Vec<Vec<String>>,
    pub binds: Binds,
    pub modes: HashMap<String, Binds>,
    pub triggers: HashMap<Trigger, Bind>,
    rules: Vec<Rule>,
    /// Every file read, for watching.
    pub files: Vec<PathBuf>,
}

/// A problem with a configuration file. Lines and columns count from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { file, line, column, message } = self;
        write!(f, "{}:{line}:{column}: {message}", file.display())
    }
}

impl std::error::Error for Error {}

impl Config {
    /// The built-in configuration.
    pub fn builtin() -> Self {
        let mut config = parse::base();
        parse::text(&mut config, Path::new("<built-in>"), DEFAULT)
            .expect("the built-in configuration is tested to be valid");
        config
    }

    /// Reads a file and everything it includes.
    pub fn load(path: &Path) -> Result<Self, Error> {
        // Settings default to the built-in ones; bindings start out empty.
        let mut config = Self {
            binds: HashMap::new(),
            modes: HashMap::new(),
            triggers: HashMap::new(),
            ..Self::builtin()
        };
        parse::file(&mut config, path)?;
        parse::check(&config, path)?;
        Ok(config)
    }

    fn material_names(&self) -> impl Iterator<Item = &String> {
        let windows = self.rules.iter().filter_map(|r| r.effect.material.as_ref());
        let layers = self.layer_rules.iter().filter_map(|r| r.material.as_ref());
        windows.chain(layers).filter(|n| *n != Material::NONE)
    }

    /// Those that a rule asks for, while there is blur for them to draw.
    pub fn used_materials(&self) -> Vec<Material> {
        let used = |m: &&Material| self.material_names().any(|n| *n == m.name);
        self.materials.iter().filter(|_| self.blur.enabled).filter(used).cloned().collect()
    }

    /// Combines all rules matching a layer surface. Later rules win.
    pub fn layer_look(&self, namespace: &str) -> LayerLook {
        let mut look = LayerLook::default();
        for rule in &self.layer_rules {
            if rule.matches.iter().any(|m| m.is_match(namespace)) {
                if let Some(name) = &rule.material {
                    look.material = Some(name.clone()).filter(|n| n != Material::NONE);
                    look.blur |= look.material.is_some();
                }
                look.blur = rule.blur.unwrap_or(look.blur);
                look.corner_radius = rule.corner_radius.unwrap_or(look.corner_radius);
            }
        }
        look
    }

    /// Combines all rules matching a window. Later rules win.
    pub fn rules_for(&self, app_id: &str, title: &str) -> RuleEffect {
        let hits =
            |pattern: &Option<Regex>, text| pattern.as_ref().is_none_or(|p| p.is_match(text));
        let mut out = RuleEffect::default();
        for rule in &self.rules {
            if rule.matches.iter().any(|m| hits(&m.app_id, app_id) && hits(&m.title, title)) {
                let e = &rule.effect;
                out.floating = e.floating.or(out.floating);
                out.size = e.size.or(out.size);
                out.workspace = e.workspace.or(out.workspace);
                out.maximized = e.maximized.or(out.maximized);
                out.fullscreen = e.fullscreen.or(out.fullscreen);
                out.sticky = e.sticky.or(out.sticky);
                out.border = e.border.or(out.border);
                out.floating_border = e.floating_border.or(out.floating_border);
                out.keep_centered = e.keep_centered.or(out.keep_centered);
                out.opacity = e.opacity.or(out.opacity);
                out.dim = e.dim.or(out.dim);
                out.blur = e.blur.or(out.blur);
                if e.material.is_some() {
                    out.material.clone_from(&e.material);
                }
                out.swallow = e.swallow.or(out.swallow);
            }
        }
        out
    }
}

/// `$XDG_CONFIG_HOME/laikawm/config.kdl`, or the same under `~/.config`.
pub fn default_path() -> Option<PathBuf> {
    let absolute = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
    let dir = absolute("XDG_CONFIG_HOME").or_else(|| Some(absolute("HOME")?.join(".config")))?;
    Some(dir.join("laikawm/config.kdl"))
}
