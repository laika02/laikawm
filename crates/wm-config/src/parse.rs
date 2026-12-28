use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use kdl::{KdlDocument, KdlNode, KdlValue};
use regex::Regex;
use wm_core::{Axis, Command, Direction, LayoutParams, WorkspaceId};

use crate::effects::LayerRule;
use crate::{
    Action, Animation, Animations, Bind, Binds, Blur, Color, Config, Curve, Error, Hook, Key,
    Keyboard, Match, Material, ModKey, NightLight, NightMode, OutputConfig, Pointer, Rule,
    RuleEffect, ScreenShader, Shadow, Switch, Trigger,
};

fn number(value: &KdlValue) -> Option<f64> {
    value.as_float().or_else(|| value.as_integer().map(|n| n as f64))
}

const MAX_INCLUDE_DEPTH: usize = 16;

const NO_ANIMATION: Animation =
    Animation { duration: std::time::Duration::ZERO, curve: Curve::LINEAR };

/// Placeholder values; the built-in configuration sets every one of them.
pub fn base() -> Config {
    Config {
        layout: LayoutParams::default(),
        background: [0.0, 0.0, 0.0, 1.0],
        border_width: 1,
        border_focused: [1.0; 4],
        border_unfocused: [0.5, 0.5, 0.5, 1.0],
        border_urgent: [1.0; 4],
        corner_radius: 0,
        dim_inactive: 0.0,
        shadow: Shadow { radius: 0, focused: [0.0; 4], unfocused: [0.0; 4] },
        blur: Blur {
            enabled: false,
            xray: false,
            radius: 3.0,
            passes: 2,
            brightness: 1.0,
            contrast: 1.0,
            saturation: 1.0,
        },
        materials: Material::BUILT_IN.map(Material::new).to_vec(),
        animations: Animations {
            enabled: false,
            window_open: NO_ANIMATION,
            window_close: NO_ANIMATION,
            window_move: NO_ANIMATION,
            window_resize: NO_ANIMATION,
            workspace_switch: NO_ANIMATION,
        },
        night_light: NightLight { temperature: 4000, schedule: None },
        screen_shader: ScreenShader {
            enabled: false,
            file: None,
            fps: 30.0,
            pointer_plane: false,
            values: Vec::new(),
        },
        hooks: Vec::new(),
        profiler: false,
        profiler_panel: false,
        layer_rules: Vec::new(),
        tab_bar_height: 0,
        tab_active: [1.0; 4],
        tab_inactive: [0.5, 0.5, 0.5, 1.0],
        focus_follows_mouse: false,
        focus_crosses_outputs: true,
        fresh_workspace_at_end: false,
        workspace_distance: 350.0,
        swipe_speed_limit: None,
        mod_key: ModKey::Super,
        keyboard: Keyboard {
            layout: String::new(),
            variant: String::new(),
            options: String::new(),
            repeat_delay: 400,
            repeat_rate: 30,
        },
        touchpad: Pointer::default(),
        mouse: Pointer::default(),
        outputs: Vec::new(),
        cursor_theme: None,
        cursor_size: None,
        environment: Vec::new(),
        draw_ahead: false,
        xwayland: true,
        startup: Vec::new(),
        binds: HashMap::new(),
        modes: HashMap::new(),
        triggers: HashMap::new(),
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

    fn float(&self, node: &KdlNode, min: f64, max: f64) -> Result<f64> {
        let what = format!("a number from {min} to {max}");
        let value = self.one(node, &what)?;
        value
            .as_float()
            .or(value.as_integer().map(|n| n as f64))
            .filter(|n| (min..=max).contains(n))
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

    fn switch(&self, node: &KdlNode) -> Result<Switch> {
        Ok(match self.string(node)? {
            "on" => Switch::On,
            "off" => Switch::Off,
            "toggle" => Switch::Toggle,
            _ => {
                let what = "\"on\", \"off\" or \"toggle\"";
                return Err(self.error(node, format!("'{}' needs {what}", node.name().value())));
            }
        })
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
                    "toggle" => return Ok(Action::Command(Command::ToggleSplitNext {})),
                    "horizontal" => Some(Axis::Horizontal),
                    "vertical" => Some(Axis::Vertical),
                    "none" => None,
                    _ => {
                        let m =
                            "'split' needs \"horizontal\", \"vertical\", \"toggle\" or \"none\"";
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
            "workspace-next" => plain(Command::NextWorkspace {})?,
            "workspace-previous" => plain(Command::PreviousWorkspace {})?,
            "float" => Action::Command(Command::SetFloating { floating: self.boolean(node)? }),
            "float-toggle" => plain(Command::ToggleFloating {})?,
            "focus-layer-toggle" => plain(Command::FocusOtherLayer {})?,
            "sticky-toggle" => plain(Command::ToggleSticky {})?,
            "maximize-toggle" => plain(Command::ToggleMaximized {})?,
            "fullscreen-toggle" => plain(Command::ToggleFullscreen {})?,
            "scratchpad-toggle" => plain(Command::ToggleScratchpad {})?,
            "move-to-scratchpad" => plain(Command::MoveToScratchpad {})?,
            "exec" => Action::Exec(self.program(node)?),
            "exec-sh" => {
                Action::Exec(vec!["sh".into(), "-c".into(), self.string(node)?.to_string()])
            }
            "power-outputs" => match self.string(node)? {
                "on" => Action::PowerOutputs(true),
                "off" => Action::PowerOutputs(false),
                _ => return Err(self.error(node, "'power-outputs' needs \"on\" or \"off\"")),
            },
            "screen-shader" => Action::ScreenShader(self.switch(node)?),
            "profiler" => Action::Profiler(self.switch(node)?),
            "night-light" => Action::NightLight(match self.string(node)? {
                "on" => NightMode::On,
                "off" => NightMode::Off,
                "auto" => NightMode::Auto,
                "toggle" => NightMode::Toggle,
                _ => {
                    let m = "'night-light' needs \"on\", \"off\", \"auto\" or \"toggle\"";
                    return Err(self.error(node, m));
                }
            }),
            "enter-mode" => Action::EnterMode(self.string(node)?.to_string()),
            "exit-mode" => self.none(node).map(|()| Action::ExitMode)?,
            "window-close" => self.none(node).map(|()| Action::CloseWindow)?,
            "shortcuts-inhibit-toggle" => {
                self.none(node).map(|()| Action::ToggleShortcutsInhibit)?
            }
            "reload-config" => self.none(node).map(|()| Action::ReloadConfig)?,
            "quit" => match node.entries() {
                [e] if e.name().is_some_and(|n| n.value() == "confirm") => {
                    let confirm = e.value().as_bool();
                    let m = "'confirm' needs #true or #false";
                    Action::Quit { confirm: confirm.ok_or_else(|| self.error(node, m))? }
                }
                _ => self.none(node).map(|()| Action::Quit { confirm: false })?,
            },
            other => return Err(self.error(node, format!("unknown action '{other}'"))),
        })
    }

    /// The actions in a node's block; at least one.
    fn actions(&self, node: &KdlNode) -> Result<Vec<Action>> {
        let actions = node.children().map_or(&[][..], |c| c.nodes());
        if actions.is_empty() {
            return Err(self.error(node, format!("'{}' has no action", node.name().value())));
        }
        actions.iter().map(|n| self.action(n)).collect()
    }

    fn trigger(&self, config: &mut Config, node: &KdlNode, trigger: Trigger) -> Result<()> {
        // Closing the lid must work while locked, or it could not relock.
        let when_locked = matches!(trigger, Trigger::LidClose | Trigger::LidOpen);
        let bind = Bind { actions: self.actions(node)?, when_locked, ..Bind::default() };
        if config.triggers.insert(trigger, bind).is_some() {
            return Err(self.error(node, format!("'{}' is bound twice", node.name().value())));
        }
        Ok(())
    }

    fn blur(&self, blur: &mut Blur, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            match n.name().value() {
                "enabled" => blur.enabled = self.boolean(n)?,
                "xray" => blur.xray = self.boolean(n)?,
                "radius" => blur.radius = self.float(n, 0.5, 20.0)?,
                "passes" => blur.passes = self.int(n, 1, 6)?,
                "brightness" => blur.brightness = self.float(n, 0.0, 2.0)?,
                "contrast" => blur.contrast = self.float(n, 0.0, 2.0)?,
                "saturation" => blur.saturation = self.float(n, 0.0, 2.0)?,
                _ => return Err(self.unknown(n, "blur")),
            }
        }
        Ok(())
    }

    fn layer_rule(&self, node: &KdlNode) -> Result<LayerRule> {
        let mut rule =
            LayerRule { matches: Vec::new(), blur: None, material: None, corner_radius: None };
        for n in self.block(node)? {
            match n.name().value() {
                "match" => {
                    let pattern = match n.entries() {
                        [e] if e.name().is_some_and(|n| n.value() == "namespace") => {
                            e.value().as_string()
                        }
                        _ => None,
                    };
                    let pattern =
                        pattern.ok_or_else(|| self.error(n, "match by namespace=\"...\""))?;
                    let regex = Regex::new(pattern)
                        .map_err(|e| self.error(n, format!("bad pattern: {e}")))?;
                    rule.matches.push(regex);
                }
                "blur" => rule.blur = Some(self.boolean(n)?),
                "material" => rule.material = Some(self.string(n)?.to_string()),
                "corner-radius" => rule.corner_radius = Some(self.int(n, 0, 100)?),
                _ => return Err(self.unknown(n, "layer-rule")),
            }
        }
        if rule.matches.is_empty() {
            return Err(self.error(node, "'layer-rule' needs a 'match'"));
        }
        Ok(rule)
    }

    fn animations(&self, animations: &mut Animations, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            let animation = match n.name().value() {
                "enabled" => {
                    animations.enabled = self.boolean(n)?;
                    continue;
                }
                "window-open" => &mut animations.window_open,
                "window-close" => &mut animations.window_close,
                "window-move" => &mut animations.window_move,
                "window-resize" => &mut animations.window_resize,
                "workspace-switch" => &mut animations.workspace_switch,
                _ => return Err(self.unknown(n, "animations")),
            };
            let settings = self.block(n)?;
            for n in settings {
                match n.name().value() {
                    "duration-ms" => {
                        let ms = self.int(n, 0, 5000)?;
                        animation.duration = std::time::Duration::from_millis(ms as u64);
                        if matches!(animation.curve, Curve::Spring(_)) {
                            animation.curve = Curve::SWIFT;
                        }
                    }
                    "curve" => {
                        if matches!(animation.curve, Curve::Spring(_)) {
                            animation.duration = std::time::Duration::from_millis(220);
                        }
                        animation.curve = self.curve(n)?;
                    }
                    "spring" if settings.len() > 1 => {
                        let m = "a 'spring' takes as long as it takes, without 'duration-ms' \
                                 or 'curve'";
                        return Err(self.error(n, m));
                    }
                    "spring" => *animation = self.spring(n)?,
                    other => return Err(self.error(n, format!("unknown setting '{other}'"))),
                }
            }
        }
        Ok(())
    }

    fn spring(&self, node: &KdlNode) -> Result<Animation> {
        let numbers: Vec<_> = self.args(node)?.into_iter().filter_map(number).collect();
        match numbers[..] {
            [damping, stiffness]
                if (0.2..=1.0).contains(&damping) && (50.0..=5000.0).contains(&stiffness) =>
            {
                Ok(Animation::spring(damping, stiffness))
            }
            _ => {
                Err(self.error(node, "'spring' needs a damping (0.2-1) and a stiffness (50-5000)"))
            }
        }
    }

    fn curve(&self, node: &KdlNode) -> Result<Curve> {
        let curve = match self.args(node)?[..] {
            [name] => name.as_string().and_then(Curve::named),
            [a, b, c, d] => match [a, b, c, d].map(number) {
                [Some(x1), Some(y1), Some(x2), Some(y2)] => {
                    let time = 0.0..=1.0;
                    let sane = |y: f64| (-2.0..=3.0).contains(&y);
                    let valid = time.contains(&x1) && time.contains(&x2) && sane(y1) && sane(y2);
                    valid.then_some(Curve::Bezier([x1, y1, x2, y2]))
                }
                _ => None,
            },
            _ => None,
        };
        curve.ok_or_else(|| {
            let m = "'curve' needs \"linear\", \"ease\", \"ease-in\", \"ease-out\", \
                     \"ease-in-out\", or x1 y1 x2 y2 with both x from 0 to 1";
            self.error(node, m)
        })
    }

    fn night_light(&self, night: &mut NightLight, node: &KdlNode) -> Result<()> {
        let time = |n| -> Result<u32> {
            let parse = |text: &str| {
                let (h, m) = text.split_once(':')?;
                let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
                (h < 24 && m < 60).then_some(h * 60 + m)
            };
            parse(self.string(n)?).ok_or_else(|| self.error(n, "times look like \"21:30\""))
        };
        let (mut from, mut to) = night.schedule.unzip();
        for n in self.block(node)? {
            match n.name().value() {
                "temperature" => night.temperature = self.int(n, 1000, 10000)?,
                "from" => from = Some(time(n)?),
                "to" => to = Some(time(n)?),
                _ => return Err(self.unknown(n, "night-light")),
            }
        }
        if from.is_some() != to.is_some() {
            return Err(self.error(node, "a schedule needs both 'from' and 'to'"));
        }
        night.schedule = from.zip(to);
        Ok(())
    }

    fn screen_shader(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        let shader = &mut config.screen_shader;
        for n in self.block(node)? {
            match n.name().value() {
                "enabled" => shader.enabled = self.boolean(n)?,
                "file" => {
                    let target = self.path_to(self.string(n)?);
                    // A change to it counts like one to the configuration.
                    config.files.push(target.clone());
                    shader.file = Some(target);
                }
                "fps" => shader.fps = self.float(n, 0.0, 240.0)?,
                "pointer" => {
                    shader.pointer_plane = match self.string(n)? {
                        "shader" => false,
                        "plane" => true,
                        _ => return Err(self.error(n, "'pointer' needs \"shader\" or \"plane\"")),
                    }
                }
                "values" => self.values(&mut shader.values, n)?,
                _ => return Err(self.unknown(n, "screen-shader")),
            }
        }
        Ok(())
    }

    /// Constants of a shader.
    fn values(&self, values: &mut Vec<(String, f64)>, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            let name = n.name().value().to_string();
            let value = self.float(n, -1e6, 1e6)?;
            // Later files may override.
            values.retain(|(other, _)| *other != name);
            values.push((name, value));
        }
        Ok(())
    }

    fn material(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        let name = match node.entries() {
            [e] if e.name().is_none() => e.value().as_string(),
            _ => None,
        };
        let name = name.filter(|n| *n != Material::NONE);
        let name = name
            .ok_or_else(|| self.error(node, "'material' needs a name, and \"none\" is not one"))?;
        let at = config.materials.iter().position(|m| m.name == name).unwrap_or_else(|| {
            config.materials.push(Material::new(name));
            config.materials.len() - 1
        });
        for n in node.children().map_or(&[][..], |c| c.nodes()) {
            let material = &mut config.materials[at];
            match n.name().value() {
                "file" => {
                    let target = self.path_to(self.string(n)?);
                    // A change to it counts like one to the configuration.
                    config.files.push(target.clone());
                    material.file = Some(target);
                }
                "fps" => material.fps = self.float(n, 0.0, 240.0)?,
                "values" => self.values(&mut material.values, n)?,
                _ => return Err(self.unknown(n, "material")),
            }
        }
        if config.materials[at].file.is_none() && !Material::BUILT_IN.contains(&name) {
            let known = Material::BUILT_IN.join(" and ");
            return Err(self.error(node, format!("it needs a 'file'; only {known} are built in")));
        }
        Ok(())
    }

    /// Of a file named in this one.
    fn path_to(&self, name: &str) -> PathBuf {
        let target = Path::new(name);
        match (target.strip_prefix("~"), std::env::var_os("HOME")) {
            (Ok(rest), Some(home)) => Path::new(&home).join(rest),
            _ => self.path.parent().unwrap_or(Path::new("")).join(target),
        }
    }

    fn hook(&self, node: &KdlNode) -> Result<Hook> {
        let (mut event, mut app_id) = (None, None);
        for entry in node.entries() {
            match (entry.name().map(|n| n.value()), entry.value().as_string()) {
                (Some("event"), Some(name)) => event = Some(name),
                (Some("app-id"), Some(pattern)) => {
                    let regex = Regex::new(pattern)
                        .map_err(|e| self.error(node, format!("bad pattern: {e}")))?;
                    app_id = Some(regex);
                }
                _ => return Err(self.error(node, "hooks take event=... and app-id=...")),
            }
        }
        let event = event.filter(|e| Hook::EVENTS.contains(e)).ok_or_else(|| {
            self.error(node, format!("'hook' needs event=, one of {}", Hook::EVENTS.join(", ")))
        })?;
        if app_id.is_some() && !event.starts_with("window-") {
            return Err(self.error(node, "app-id only fits window events"));
        }
        // Only programs: a hook that acted directly could trigger itself.
        let commands = self.actions(node)?.into_iter().map(|action| match action {
            Action::Exec(words) => Ok(words),
            _ => Err(self.error(node, "hooks can only 'exec' and 'exec-sh'")),
        });
        Ok(Hook { event: event.to_string(), app_id, commands: commands.collect::<Result<_>>()? })
    }

    fn gestures(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            let direction = match n.name().value() {
                "swipe-left" => Direction::Left,
                "swipe-right" => Direction::Right,
                "swipe-up" => Direction::Up,
                "swipe-down" => Direction::Down,
                "workspace-distance" => {
                    config.workspace_distance = self.int(n, 100, 2000)?.into();
                    continue;
                }
                "speed-limit" => {
                    let limit = match self.args(n)?[..] {
                        [value] => number(value).filter(|l| *l == 0.0 || (1.0..=50.0).contains(l)),
                        _ => None,
                    };
                    let m = "'speed-limit' needs a number from 1 to 50, or 0 for none";
                    let limit = limit.ok_or_else(|| self.error(n, m))?;
                    config.swipe_speed_limit = (limit > 0.0).then_some(limit);
                    continue;
                }
                _ => return Err(self.unknown(n, "gestures")),
            };
            let (mut fingers, mut follow) = (None, false);
            for e in n.entries() {
                match (e.name().map(|n| n.value()), e.value().as_integer(), e.value().as_bool()) {
                    (Some("fingers"), Some(count @ 3..=5), _) => fingers = Some(count as u32),
                    (Some("follow"), _, Some(value)) => follow = value,
                    _ => {
                        let m = "swipes take fingers=3, 4 or 5, and follow=#true";
                        return Err(self.error(n, m));
                    }
                }
            }
            let fingers = fingers.ok_or_else(|| self.error(n, "swipes need fingers=3, 4 or 5"))?;
            if follow && !matches!(direction, Direction::Up | Direction::Down) {
                return Err(self.error(n, "only swipe-up and swipe-down take follow=#true"));
            }
            let trigger = Trigger::Swipe(fingers, direction);
            self.trigger(config, n, trigger)?;
            config.triggers.entry(trigger).and_modify(|bind| bind.follow = follow);
        }
        Ok(())
    }

    fn output(&self, node: &KdlNode) -> Result<OutputConfig> {
        let name = match node.entries() {
            [e] if e.name().is_none() => e.value().as_string(),
            _ => None,
        };
        let name = name.ok_or_else(|| self.error(node, "'output' needs a name"))?;
        let mut out = OutputConfig {
            name: name.to_string(),
            enabled: true,
            mode: None,
            scale: None,
            position: None,
            rotation: 0,
            vrr: false,
        };
        for n in node.children().map_or(&[][..], |c| c.nodes()) {
            match n.name().value() {
                "enabled" => out.enabled = self.boolean(n)?,
                "vrr" => out.vrr = self.boolean(n)?,
                "scale" => out.scale = Some(self.float(n, 0.5, 4.0)?),
                "rotation" => {
                    out.rotation = match self.int(n, 0, 270)? {
                        r @ (0 | 90 | 180 | 270) => r as u32,
                        _ => return Err(self.error(n, "'rotation' needs 0, 90, 180 or 270")),
                    }
                }
                "position" => {
                    let at = |v: &KdlValue| {
                        v.as_integer().filter(|n| (-65536..=65536).contains(n)).map(|n| n as i32)
                    };
                    out.position = match self.args(n)?[..] {
                        [x, y] => at(x).zip(at(y)),
                        _ => None,
                    };
                    if out.position.is_none() {
                        return Err(self.error(n, "'position' needs x and y"));
                    }
                }
                "mode" => {
                    out.mode = parse_mode(self.string(n)?);
                    if out.mode.is_none() {
                        return Err(
                            self.error(n, "modes look like \"1920x1080\" or \"1920x1080@60\"")
                        );
                    }
                }
                _ => return Err(self.unknown(n, "output")),
            }
        }
        Ok(out)
    }

    fn pointer(&self, node: &KdlNode, touchpad: bool) -> Result<Pointer> {
        let mut out = Pointer::default();
        for n in self.block(node)? {
            match n.name().value() {
                "tap" if touchpad => out.tap = Some(self.boolean(n)?),
                "tap-drag" if touchpad => out.tap_drag = Some(self.boolean(n)?),
                "disable-while-typing" if touchpad => {
                    out.disable_while_typing = Some(self.boolean(n)?)
                }
                "natural-scroll" => out.natural_scroll = Some(self.boolean(n)?),
                "middle-emulation" => out.middle_emulation = Some(self.boolean(n)?),
                "left-handed" => out.left_handed = Some(self.boolean(n)?),
                "accel-speed" => out.accel_speed = Some(self.float(n, -1.0, 1.0)?),
                "accel-profile" => {
                    out.flat = match self.string(n)? {
                        "flat" => Some(true),
                        "adaptive" => Some(false),
                        _ => {
                            let m = "'accel-profile' needs \"flat\" or \"adaptive\"";
                            return Err(self.error(n, m));
                        }
                    }
                }
                _ => return Err(self.unknown(n, node.name().value())),
            }
        }
        Ok(out)
    }

    fn environment(&self, config: &mut Config, node: &KdlNode) -> Result<()> {
        for n in self.block(node)? {
            let (name, value) = (n.name().value(), self.string(n)?);
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Err(self.error(n, "not a valid environment variable"));
            }
            config.environment.push((name.into(), value.into()));
        }
        Ok(())
    }

    fn binds(&self, nodes: &[KdlNode], out: &mut Binds) -> Result<()> {
        for node in nodes {
            let name = node.name().value();
            let key = Key::parse(name).map_err(|m| self.error(node, m))?;
            let mut bind = Bind { actions: self.actions(node)?, ..Bind::default() };
            for entry in node.entries() {
                match (entry.name().map(|n| n.value()), entry.value().as_bool()) {
                    (Some("repeat"), Some(value)) => bind.repeat = value,
                    (Some("when-locked"), Some(value)) => bind.when_locked = value,
                    _ => {
                        let m = "only repeat=#true and when-locked=#true may follow a key";
                        return Err(self.error(node, m));
                    }
                }
            }
            if out.insert(key, bind).is_some() {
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
                "sticky" => effect.sticky = Some(self.boolean(n)?),
                "dim" => effect.dim = Some(self.boolean(n)?),
                "blur" => effect.blur = Some(self.boolean(n)?),
                "material" => effect.material = Some(self.string(n)?.to_string()),
                "swallow" => effect.swallow = Some(self.boolean(n)?),
                "border" => effect.border = Some(self.int(n, 0, 50)?),
                "floating-border" => effect.floating_border = Some(self.int(n, 0, 50)?),
                "keep-centered" => effect.keep_centered = Some(self.boolean(n)?),
                "opacity" => effect.opacity = Some(self.float(n, 0.0, 1.0)?),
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
                            "mode" => {
                                config.layout.manual = match self.string(n)? {
                                    "dwindle" => false,
                                    "manual" => true,
                                    _ => {
                                        let m = "'mode' needs \"dwindle\" or \"manual\"";
                                        return Err(self.error(n, m));
                                    }
                                };
                            }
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
                                        "urgent" => config.border_urgent = self.color(n)?,
                                        _ => return Err(self.unknown(n, "border")),
                                    }
                                }
                            }
                            "corner-radius" => config.corner_radius = self.int(n, 0, 100)?,
                            "dim-inactive" => config.dim_inactive = self.float(n, 0.0, 1.0)?,
                            "blur" => self.blur(&mut config.blur, n)?,
                            "shadow" => {
                                for n in self.block(n)? {
                                    match n.name().value() {
                                        "radius" => config.shadow.radius = self.int(n, 0, 100)?,
                                        "focused" => config.shadow.focused = self.color(n)?,
                                        "unfocused" => config.shadow.unfocused = self.color(n)?,
                                        _ => return Err(self.unknown(n, "shadow")),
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
                "animations" => self.animations(&mut config.animations, node)?,
                "night-light" => self.night_light(&mut config.night_light, node)?,
                "screen-shader" => self.screen_shader(config, node)?,
                "profiler" => match self.string(node)? {
                    "on" => (config.profiler, config.profiler_panel) = (true, true),
                    "counters" => (config.profiler, config.profiler_panel) = (true, false),
                    "off" => (config.profiler, config.profiler_panel) = (false, false),
                    _ => return Err(self.error(node, "'profiler' needs on or off (or counters)")),
                },
                "hook" => config.hooks.push(self.hook(node)?),
                "focus" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "follows-mouse" => config.focus_follows_mouse = self.boolean(n)?,
                            "cross-outputs" => config.focus_crosses_outputs = self.boolean(n)?,
                            _ => return Err(self.unknown(n, "focus")),
                        }
                    }
                }
                "workspaces" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "fresh-at-end" => config.fresh_workspace_at_end = self.boolean(n)?,
                            _ => return Err(self.unknown(n, "workspaces")),
                        }
                    }
                }
                "input" => self.input(config, node)?,
                "output" => {
                    let output = self.output(node)?;
                    // Later files, such as one per machine, may override.
                    config.outputs.retain(|o| o.name != output.name);
                    config.outputs.push(output);
                }
                "cursor" => {
                    for n in self.block(node)? {
                        match n.name().value() {
                            "theme" => config.cursor_theme = Some(self.string(n)?.into()),
                            "size" => config.cursor_size = Some(self.int(n, 8, 256)? as u32),
                            _ => return Err(self.unknown(n, "cursor")),
                        }
                    }
                }
                "environment" => self.environment(config, node)?,
                "draw-ahead" => config.draw_ahead = self.boolean(node)?,
                "xwayland" => config.xwayland = self.boolean(node)?,
                "gestures" => self.gestures(config, node)?,
                "lid-close" => self.trigger(config, node, Trigger::LidClose)?,
                "lid-open" => self.trigger(config, node, Trigger::LidOpen)?,
                "spawn-sh-at-startup" => {
                    let command = self.string(node)?.to_string();
                    config.startup.push(vec!["sh".into(), "-c".into(), command]);
                }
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
                "material" => self.material(config, node)?,
                "layer-rule" => config.layer_rules.push(self.layer_rule(node)?),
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
                "touchpad" => config.touchpad = self.pointer(n, true)?,
                "mouse" => config.mouse = self.pointer(n, false)?,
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
        let what = "a file name, and at most optional=#true";
        let (mut name, mut optional) = (None, false);
        for entry in node.entries() {
            match (entry.name().map(|n| n.value()), entry.value()) {
                (None, KdlValue::String(s)) if name.is_none() => name = Some(s.as_str()),
                (Some("optional"), KdlValue::Bool(value)) => optional = *value,
                _ => return Err(self.error(node, format!("'include' needs {what}"))),
            }
        }
        let Some(name) = name else {
            return Err(self.error(node, format!("'include' needs {what}")));
        };
        let target = self.path_to(name);
        if optional && !target.exists() {
            // Watched all the same, so that it counts once it appears.
            config.files.push(target);
            return Ok(());
        }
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

/// "1920x1080" or "1920x1080@59.94".
fn parse_mode(text: &str) -> Option<(i32, i32, Option<f64>)> {
    let (size, refresh) = match text.split_once('@') {
        Some((size, rate)) => {
            let rate: f64 = rate.trim_end_matches("Hz").parse().ok()?;
            (size, Some(Some(rate).filter(|r| (1.0..=1000.0).contains(r))?))
        }
        None => (text, None),
    };
    let (w, h) = size.split_once('x')?;
    let side = |s: &str| s.parse().ok().filter(|n| (1..=32767).contains(n));
    Some((side(w)?, side(h)?, refresh))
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
    let all = all.flat_map(|b| b.values()).chain(config.triggers.values());
    for action in all.flat_map(|b| &b.actions) {
        if let Action::EnterMode(name) = action
            && !config.modes.contains_key(name)
        {
            let message = format!("enter-mode \"{name}\": there is no such mode");
            return Err(Error { file: path.into(), line: 1, column: 1, message });
        }
    }
    if let Some(name) =
        config.material_names().find(|n| config.materials.iter().all(|m| m.name != **n))
    {
        let message = format!("material \"{name}\": there is no such material");
        return Err(Error { file: path.into(), line: 1, column: 1, message });
    }
    Ok(())
}
