use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use kdl::{KdlDocument, KdlNode, KdlValue};
use regex::Regex;
use wm_core::{Axis, Command, Direction, LayoutParams, WorkspaceId};

use crate::{
    Action, Bind, Binds, Color, Config, Error, Key, Keyboard, Match, ModKey, Rule, RuleEffect,
};

const MAX_INCLUDE_DEPTH: usize = 16;

/// Placeholder values; the built-in configuration sets every one of them.
pub fn base() -> Config {
    Config {
        layout: LayoutParams::default(),
        background: [0.0, 0.0, 0.0, 1.0],
        border_width: 1,
        border_focused: [1.0; 4],
        border_unfocused: [0.5, 0.5, 0.5, 1.0],
        tab_bar_height: 0,
        tab_active: [1.0; 4],
        tab_inactive: [0.5, 0.5, 0.5, 1.0],
        focus_follows_mouse: false,
        focus_crosses_outputs: true,
        mod_key: ModKey::Super,
        keyboard: Keyboard {
            layout: String::new(),
            variant: String::new(),
            options: String::new(),
            repeat_delay: 400,
            repeat_rate: 30,
        },
        startup: Vec::new(),
        binds: HashMap::new(),
        modes: HashMap::new(),
        rules: Vec::new(),
        files: Vec::new(),
    }
}

/// One file being parsed: turns nodes into errors with a position.
struct Source<'a> {
    path: &'a Path,
    text: &'a str,
    /// Files currently being included, outermost first.
    stack: &'a [PathBuf],
}

type Result<T> = std::result::Result<T, Error>;

impl Source<'_> {
    fn error_at(&self, offset: usize, message: impl Into<String>) -> Error {
        let before: String =
            String::from_utf8_lossy(&self.text.as_bytes()[..offset.min(self.text.len())])
                .into_owned();
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        Error { file: self.path.into(), line, column, message: message.into() }
    }

    fn error(&self, node: &KdlNode, message: impl Into<String>) -> Error {
        self.error_at(node.name().span().offset(), message)
    }

    fn unknown(&self, node: &KdlNode, place: &str) -> Error {
        self.error(node, format!("unknown setting '{}' in {place}", node.name().value()))
    }

    /// Positional arguments. Rejects properties and children.
    fn args<'n>(&self, node: &'n KdlNode) -> Result<Vec<&'n KdlValue>> {
        if let Some(property) = node.entries().iter().find_map(|e| e.name()) {
            return Err(self.error(node, format!("unexpected property '{}'", property.value())));
        }
        if node.children().is_some_and(|c| !c.nodes().is_empty()) {
            return Err(self.error(node, format!("'{}' takes no block", node.name().value())));
        }
        Ok(node.entries().iter().map(|e| e.value()).collect())
    }

    fn one<'n>(&self, node: &'n KdlNode, what: &str) -> Result<&'n KdlValue> {
        match self.args(node)?[..] {
            [value] => Ok(value),
            _ => Err(self.error(node, format!("'{}' needs {what}", node.name().value()))),
        }
    }

    fn none(&self, node: &KdlNode) -> Result<()> {
        match self.args(node)?[..] {
            [] => Ok(()),
            _ => Err(self.error(node, format!("'{}' takes no value", node.name().value()))),
        }
    }

    fn int(&self, node: &KdlNode, min: i32, max: i32) -> Result<i32> {
        let what = format!("a whole number from {min} to {max}");
        let value = self.one(node, &what)?.as_integer();
        value
            .filter(|n| (min as i128..=max as i128).contains(n))
            .map(|n| n as i32)
            .ok_or_else(|| self.error(node, format!("'{}' needs {what}", node.name().value())))
    }

    fn boolean(&self, node: &KdlNode) -> Result<bool> {
        let what = "#true or #false";
        self.one(node, what)?
            .as_bool()
            .ok_or_else(|| self.error(node, format!("'{}' needs {what}", node.name().value())))
    }

    fn string<'n>(&self, node: &'n KdlNode) -> Result<&'n str> {
        let what = "a string";
        self.one(node, what)?
            .as_string()
            .ok_or_else(|| self.error(node, format!("'{}' needs {what}", node.name().value())))
    }

    fn color(&self, node: &KdlNode) -> Result<Color> {
        let bad = || self.error(node, "colors look like \"#89aabb\" or \"#89aabbff\"");
        let hex = self.string(node)?.strip_prefix('#').ok_or_else(bad)?;
        if !matches!(hex.len(), 6 | 8) || !hex.is_ascii() {
            return Err(bad());
        }
        let mut out = [1.0; 4];
        for (i, channel) in out.iter_mut().take(hex.len() / 2).enumerate() {
            let byte = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| bad())?;
            *channel = byte as f32 / 255.0;
        }
        Ok(out)
    }

    fn workspace(&self, node: &KdlNode) -> Result<WorkspaceId> {
        Ok(WorkspaceId(self.int(node, 1, i32::MAX)? as u32))
    }

    fn program(&self, node: &KdlNode) -> Result<Vec<String>> {
        let words: Option<Vec<_>> =
            self.args(node)?.iter().map(|v| Some(v.as_string()?.to_string())).collect();
        words.filter(|w| !w.is_empty()).ok_or_else(|| {
            self.error(node, format!("'{}' needs a program and arguments", node.name().value()))
        })
    }

    /// The nodes in a block. Rejects arguments and properties.
    fn block<'n>(&self, node: &'n KdlNode) -> Result<&'n [KdlNode]> {
        if !node.entries().is_empty() {
            return Err(self.error(node, format!("'{}' takes only a block", node.name().value())));
        }
        Ok(node.children().map_or(&[], |c| c.nodes()))
    }

    fn direction(&self, node: &KdlNode, value: Option<&KdlValue>) -> Result<Direction> {
        Ok(match value.and_then(|v| v.as_string()) {
            Some("left") => Direction::Left,
            Some("right") => Direction::Right,
            Some("up") => Direction::Up,
            Some("down") => Direction::Down,
            _ => {
                let name = node.name().value();
                let message = format!("'{name}' needs \"left\", \"right\", \"up\" or \"down\"");
                return Err(self.error(node, message));
            }
        })
    }

    fn action(&self, node: &KdlNode) -> Result<Action> {
        let only_direction = || -> Result<Direction> {
            let value = self.one(node, "\"left\", \"right\", \"up\" or \"down\"")?;
            self.direction(node, Some(value))
        };
        let plain = |command| self.none(node).map(|()| Action::Command(command));
        Ok(match node.name().value() {
            "focus" => Action::Command(Command::FocusDirection { direction: only_direction()? }),
            "move" => Action::Command(Command::Move { direction: only_direction()? }),
            "swap" => Action::Command(Command::Swap { direction: only_direction()? }),
            "focus-output" => {
                Action::Command(Command::FocusOutputDirection { direction: only_direction()? })
            }
            "move-to-output" => {
                Action::Command(Command::MoveToOutput { direction: only_direction()? })
            }
            "move-workspace-to-output" => {
                Action::Command(Command::MoveWorkspaceToOutput { direction: only_direction()? })
            }
            "swap-outputs" => {
                Action::Command(Command::SwapWithOutput { direction: only_direction()? })
            }
            "workspace-back-and-forth" => plain(Command::BackAndForth {})?,
            "join-tabs" => Action::Command(Command::JoinTabs { direction: only_direction()? }),
            "detach-tab" => plain(Command::DetachTab {})?,
            "ungroup-tabs" => plain(Command::Ungroup {})?,
            "next-tab" => plain(Command::NextTab {})?,
            "previous-tab" => plain(Command::PreviousTab {})?,
            "resize" => {
                let args = self.args(node)?;
                let direction = self.direction(node, args.first().copied())?;
                let amount = match args[1..] {
                    [value] => value.as_integer().and_then(|n| i32::try_from(n).ok()),
                    _ => None,
                };
                let Some(amount) = amount.filter(|n| *n > 0) else {
                    return Err(self.error(node, "'resize' needs a direction and a pixel count"));
                };
                Action::Command(Command::Resize { direction, amount })
            }
            "split" => {
                let axis = match self.string(node)? {
                    "horizontal" => Some(Axis::Horizontal),
                    "vertical" => Some(Axis::Vertical),
                    "none" => None,
                    _ => {
                        let m = "'split' needs \"horizontal\", \"vertical\" or \"none\"";
                        return Err(self.error(node, m));
                    }
                };
                Action::Command(Command::SplitNext { axis })
            }
            "workspace" => {
                Action::Command(Command::SelectWorkspace { workspace: self.workspace(node)? })
            }
            "move-to-workspace" => {
                Action::Command(Command::MoveToWorkspace { workspace: self.workspace(node)? })
            }
            "float-toggle" => plain(Command::ToggleFloating {})?,
            "focus-layer-toggle" => plain(Command::FocusOtherLayer {})?,
            "sticky-toggle" => plain(Command::ToggleSticky {})?,
            "maximize-toggle" => plain(Command::ToggleMaximized {})?,
            "fullscreen-toggle" => plain(Command::ToggleFullscreen {})?,
            "scratchpad-toggle" => plain(Command::ToggleScratchpad {})?,
            "move-to-scratchpad" => plain(Command::MoveToScratchpad {})?,
            "exec" => Action::Exec(self.program(node)?),
            "enter-mode" => Action::EnterMode(self.string(node)?.to_string()),
            "exit-mode" => self.none(node).map(|()| Action::ExitMode)?,
            "window-close" => self.none(node).map(|()| Action::CloseWindow)?,
            "reload-config" => self.none(node).map(|()| Action::ReloadConfig)?,
            "quit" => self.none(node).map(|()| Action::Quit)?,
            other => return Err(self.error(node, format!("unknown action '{other}'"))),
        })
    }

    fn binds(&self, nodes: &[KdlNode], out: &mut Binds) -> Result<()> {
        for node in nodes {
            let name = node.name().value();
            let key = Key::parse(name).map_err(|m| self.error(node, m))?;
            let mut repeat = false;
            for entry in node.entries() {
                match (entry.name().map(|n| n.value()), entry.value().as_bool()) {
                    (Some("repeat"), Some(value)) => repeat = value,
                    _ => return Err(self.error(node, "only repeat=#true may follow a key")),
                }
            }
            let actions = node.children().map_or(&[][..], |c| c.nodes());
            let actions: Vec<_> = actions.iter().map(|n| self.action(n)).collect::<Result<_>>()?;
            if actions.is_empty() {
                return Err(self.error(node, format!("'{name}' has no action")));
            }
            if out.insert(key, Bind { actions, repeat }).is_some() {
                return Err(self.error(node, format!("'{name}' is bound twice")));
            }
        }
        Ok(())
    }

    fn rule(&self, node: &KdlNode) -> Result<Rule> {
        let mut rule = Rule { matches: Vec::new(), effect: RuleEffect::default() };
        let effect = &mut rule.effect;
        for n in self.block(node)? {
            match n.name().value() {
                "match" => {
                    let mut m = Match { app_id: None, title: None };
                    for entry in n.entries() {
                        let slot = match entry.name().map(|n| n.value()) {
                            Some("app-id") => &mut m.app_id,
                            Some("title") => &mut m.title,
                            _ => return Err(self.error(n, "match by app-id=... or title=...")),
                        };
                        let pattern = entry
                            .value()
                            .as_string()
                            .ok_or_else(|| self.error(n, "patterns must be strings"))?;
                        let regex = Regex::new(pattern)
                            .map_err(|e| self.error(n, format!("bad pattern: {e}")))?;
                        *slot = Some(regex);
                    }
                    if m.app_id.is_none() && m.title.is_none() {
                        return Err(self.error(n, "match by app-id=... or title=..."));
                    }
                    rule.matches.push(m);
                }
                "floating" => effect.floating = Some(self.boolean(n)?),
                "maximized" => effect.maximized = Some(self.boolean(n)?),
                "fullscreen" => effect.fullscreen = Some(self.boolean(n)?),
                "workspace" => effect.workspace = Some(self.workspace(n)?),
                "size" => {
                    let side = |v: &KdlValue| {
                        v.as_integer().filter(|n| (1..=32767).contains(n)).map(|n| n as i32)
                    };
                    effect.size = match self.args(n)?[..] {
                        [w, h] => side(w).zip(side(h)),
                        _ => None,
                    };
                    if effect.size.is_none() {
                        return Err(self.error(n, "'size' needs a width and a height"));
                    }
                }
                _ => return Err(self.unknown(n, "window-rule")),
            }
        }
        if rule.matches.is_empty() {
            return Err(self.error(node, "a window-rule needs at least one 'match'"));
        }
        Ok(rule)
    }

    fn apply(&self, config: &mut Config, document: &KdlDocument) -> Result<()> {
        for node in document.nodes() {
            match node.name().value() {
                "include" => self.include(config, node)?,
                "layout" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "gap-inner" => config.layout.gap_inner = self.int(n, 0, 500)?,
                            "gap-outer" => config.layout.gap_outer = self.int(n, 0, 500)?,
                            "split-ratio" => {
                                let what = "a number from 0.1 to 0.9";
                                let ratio = self.one(n, what)?.as_float();
                                config.layout.split_ratio =
                                    ratio.filter(|r| (0.1..=0.9).contains(r)).ok_or_else(|| {
                                        self.error(n, format!("'split-ratio' needs {what}"))
                                    })?;
                            }
                            _ => return Err(self.unknown(n, "layout")),
                        }
                    }
                }
                "appearance" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "background" => config.background = self.color(n)?,
                            "border" => {
                                for n in self.block(n)? {
                                    match n.name().value() {
                                        "width" => config.border_width = self.int(n, 0, 50)?,
                                        "focused" => config.border_focused = self.color(n)?,
                                        "unfocused" => config.border_unfocused = self.color(n)?,
                                        _ => return Err(self.unknown(n, "border")),
                                    }
                                }
                            }
                            "tabs" => {
                                for n in self.block(n)? {
                                    match n.name().value() {
                                        "height" => config.tab_bar_height = self.int(n, 4, 100)?,
                                        "active" => config.tab_active = self.color(n)?,
                                        "inactive" => config.tab_inactive = self.color(n)?,
                                        _ => return Err(self.unknown(n, "tabs")),
                                    }
                                }
                            }
                            _ => return Err(self.unknown(n, "appearance")),
                        }
                    }
                }
                "focus" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "follows-mouse" => config.focus_follows_mouse = self.boolean(n)?,
                            "cross-outputs" => config.focus_crosses_outputs = self.boolean(n)?,
                            _ => return Err(self.unknown(n, "focus")),
                        }
                    }
                }
                "input" => self.input(config, node)?,
                "spawn-at-startup" => config.startup.push(self.program(node)?),
                "binds" => self.binds(self.block(node)?, &mut config.binds)?,
                "mode" => {
                    let name = match node.entries() {
                        [e] if e.name().is_none() => e.value().as_string(),
                        _ => None,
                    };
                    let name = name.ok_or_else(|| self.error(node, "'mode' needs a name"))?;
                    let nodes = node.children().map_or(&[][..], |c| c.nodes());
                    self.binds(nodes, config.modes.entry(name.to_string()).or_default())?;
                }
                "window-rule" => config.rules.push(self.rule(node)?),
                _ => return Err(self.unknown(node, "the configuration")),
            }
        }
        Ok(())
    }

    fn input(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            match n.name().value() {
                "mod" => {
                    config.mod_key = match self.string(n)? {
                        "super" => ModKey::Super,
                        "alt" => ModKey::Alt,
                        _ => return Err(self.error(n, "'mod' needs \"super\" or \"alt\"")),
                    }
                }
                "keyboard" => {
                    let keyboard = &mut config.keyboard;
                    for n in self.block(n)? {
                        match n.name().value() {
                            "layout" => keyboard.layout = self.string(n)?.into(),
                            "variant" => keyboard.variant = self.string(n)?.into(),
                            "options" => keyboard.options = self.string(n)?.into(),
                            "repeat-delay" => keyboard.repeat_delay = self.int(n, 50, 5000)?,
                            "repeat-rate" => keyboard.repeat_rate = self.int(n, 1, 200)?,
                            _ => return Err(self.unknown(n, "keyboard")),
                        }
                    }
                }
                _ => return Err(self.unknown(n, "input")),
            }
        }
        Ok(())
    }

    fn include(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        let target = Path::new(self.string(node)?);
        let target = match (target.strip_prefix("~"), std::env::var_os("HOME")) {
            (Ok(rest), Some(home)) => Path::new(&home).join(rest),
            _ => self.path.parent().unwrap_or(Path::new("")).join(target),
        };
        let real = target
            .canonicalize()
            .map_err(|e| self.error(node, format!("cannot include {}: {e}", target.display())))?;
        if self.stack.contains(&real) {
            return Err(self.error(node, format!("{} includes itself", target.display())));
        }
        if self.stack.len() >= MAX_INCLUDE_DEPTH {
            return Err(self.error(node, "includes are nested too deeply"));
        }
        let text = std::fs::read_to_string(&target)
            .map_err(|e| self.error(node, format!("cannot read {}: {e}", target.display())))?;
        config.files.push(target.clone());
        let mut stack = self.stack.to_vec();
        stack.push(real);
        parse(config, &target, &text, &stack)
    }
}

fn parse(config: &mut Config, path: &Path, text: &str, stack: &[PathBuf]) -> Result<()> {
    let source = Source { path, text, stack };
    let document = KdlDocument::parse_v2(text).map_err(|e| {
        let Some(d) = e.diagnostics.first() else {
            return source.error_at(0, "not valid KDL");
        };
        let mut message = d.to_string();
        if let Some(help) = &d.help {
            message = format!("{message} ({help})");
        }
        source.error_at(d.span.offset(), message)
    })?;
    source.apply(config, &document)
}

pub fn text(config: &mut Config, path: &Path, text: &str) -> Result<()> {
    parse(config, path, text, &[])
}

pub fn file(config: &mut Config, path: &Path) -> Result<()> {
    let unreadable = |e: std::io::Error| Error {
        file: path.into(),
        line: 1,
        column: 1,
        message: format!("cannot read: {e}"),
    };
    let text = std::fs::read_to_string(path).map_err(unreadable)?;
    config.files.push(path.into());
    let real = path.canonicalize().map_err(unreadable)?;
    parse(config, path, &text, &[real])
}

/// Checks that only make sense once everything has been read.
pub fn check(config: &Config, path: &Path) -> Result<()> {
    let all = std::iter::once(&config.binds).chain(config.modes.values());
    for action in all.flat_map(|b| b.values()).flat_map(|b| &b.actions) {
        if let Action::EnterMode(name) = action
            && !config.modes.contains_key(name)
        {
            let message = format!("enter-mode \"{name}\": there is no such mode");
            return Err(Error { file: path.into(), line: 1, column: 1, message });
        }
    }
    Ok(())
}
