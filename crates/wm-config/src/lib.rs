//! Configuration: KDL text in, validated [`Config`] out, or one precise error.

mod keys;
mod parse;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use regex::Regex;
use wm_core::{Command, LayoutParams, WorkspaceId};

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
    Quit,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bind {
    /// Performed in order.
    pub actions: Vec<Action>,
    /// Whether holding the key repeats the actions.
    pub repeat: bool,
}

pub type Binds = HashMap<Key, Bind>;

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
    pub tab_bar_height: i32,
    pub tab_active: Color,
    pub tab_inactive: Color,
    pub focus_follows_mouse: bool,
    pub focus_crosses_outputs: bool,
    pub mod_key: ModKey,
    pub keyboard: Keyboard,
    pub startup: Vec<Vec<String>>,
    pub binds: Binds,
    pub modes: HashMap<String, Binds>,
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
        let mut config = Self { binds: HashMap::new(), modes: HashMap::new(), ..Self::builtin() };
        parse::file(&mut config, path)?;
        parse::check(&config, path)?;
        Ok(config)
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
