use std::{fs, path::PathBuf};

use wm_config::*;
use wm_core::{Command, WorkspaceId};

/// A scratch directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wm-config-{}-{name}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
    fn load(&self, text: &str) -> Result<Config, Error> {
        fs::write(self.0.join("config.kdl"), text).unwrap();
        Config::load(&self.0.join("config.kdl"))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn builtin_is_valid_as_a_user_file() {
    let dir = Dir::new("builtin");
    let config = dir.load(DEFAULT).unwrap();
    assert_eq!(config.binds, Config::builtin().binds);
    let key = Key::parse("Mod+Shift+0").unwrap();
    let command = Command::MoveToWorkspace { workspace: WorkspaceId(10) };
    assert_eq!(config.binds[&key].actions, [Action::Command(command)]);
    assert!(config.modes["resize"][&Key::parse("left").unwrap()].repeat);
}

#[test]
fn settings_default_but_bindings_do_not() {
    let dir = Dir::new("defaults");
    let config = dir.load("layout { gap-inner 1; }").unwrap();
    assert_eq!((config.layout.gap_inner, config.layout.gap_outer), (1, 8));
    assert!(config.binds.is_empty());
}

#[test]
fn hardware_settings() {
    let dir = Dir::new("hardware");
    let config = dir
        .load(
            r#"
            output "eDP-1" { scale 2; position 1920 0; mode "3840x2400@60.004"; rotation 90; }
            output "DP-1" { enabled #false; }
            input { touchpad { disable-while-typing #false; accel-speed -0.5; }; }
            gestures {
                swipe-left fingers=3 { workspace-next; }
                swipe-down fingers=3 follow=#true { exec "menu"; }
                swipe-up fingers=3 follow=#false { exec "menu"; }
            }
            lid-close { exec-sh "swaylock -f"; }
            binds { XF86AudioMute when-locked=#true { power-outputs "off"; }; }
            environment { A "b c"; }
            window-rule { match app-id="x"; opacity 0.5; border 0; sticky #true; }
            window-rule { match app-id="x"; floating-border 3; keep-centered #true; }
            "#,
        )
        .unwrap();
    let [edp, dp] = &config.outputs[..] else { panic!("{:?}", config.outputs) };
    assert_eq!((edp.scale, edp.position, edp.rotation), (Some(2.0), Some((1920, 0)), 90));
    assert_eq!(edp.mode, Some((3840, 2400, Some(60.004))));
    assert!(edp.enabled && !dp.enabled);
    assert_eq!(config.touchpad.disable_while_typing, Some(false));
    assert_eq!(config.touchpad.accel_speed, Some(-0.5));
    assert_eq!(config.touchpad.tap, None, "blocks replace the default ones");
    let swipe = &config.triggers[&Trigger::Swipe(3, wm_core::Direction::Left)];
    assert_eq!(swipe.actions, [Action::Command(Command::NextWorkspace {})]);
    let follows = |way| config.triggers[&Trigger::Swipe(3, way)].follow;
    use wm_core::Direction::*;
    assert_eq!([Left, Down, Up].map(follows), [false, true, false]);
    assert!(!swipe.when_locked && config.triggers[&Trigger::LidClose].when_locked);
    let mute = &config.binds[&Key::parse("XF86AudioMute").unwrap()];
    assert!(mute.when_locked && mute.actions == [Action::PowerOutputs(false)]);
    assert_eq!(config.environment, [("A".to_string(), "b c".to_string())]);
    let rules = config.rules_for("x", "");
    assert_eq!((rules.opacity, rules.border, rules.sticky), (Some(0.5), Some(0), Some(true)));
    assert_eq!((rules.floating_border, rules.keep_centered), (Some(3), Some(true)));
}

#[test]
fn errors_name_the_place() {
    let dir = Dir::new("errors");
    for (text, line, column, message) in [
        ("layout {\n    gap-inner \"x\"\n}", 2, 5, "whole number"),
        ("// é\nlayout {\n  é 1\n}", 3, 3, "unknown setting"),
        ("binds {\n  Mod+Nope { quit; }\n}", 2, 3, "unknown key"),
        ("binds { Hyper+A { quit; }; }", 1, 9, "unknown modifier"),
        ("binds { A { quit; }; a { quit; }; }", 1, 22, "bound twice"),
        ("binds { A { jump; }; }", 1, 13, "unknown action"),
        ("binds { A { resize \"left\" -4; }; }", 1, 13, "pixel count"),
        ("binds { A { workspace 0; }; }", 1, 13, "whole number"),
        ("binds { A { enter-mode \"x\"; }; }", 1, 1, "no such mode"),
        ("window-rule { match app-id=\"(\"; }", 1, 15, "bad pattern"),
        ("window-rule { floating #true; }", 1, 1, "at least one"),
        ("output \"a\" { mode \"1920\"; }", 1, 14, "modes look like"),
        ("gestures { swipe-up fingers=2 { quit; }; }", 1, 12, "fingers=3"),
        ("gestures { swipe-up fingers=3 follow=1 { quit; }; }", 1, 12, "follow=#true"),
        ("gestures { swipe-up follow=#true { quit; }; }", 1, 12, "fingers=3"),
        ("gestures { swipe-left fingers=3 follow=#true { quit; }; }", 1, 12, "only swipe-up"),
        ("input { mouse { tap #true; }; }", 1, 17, "unknown setting"),
        ("appearance { background \"red\"; }", 1, 14, "colors look like"),
        ("include \"absent.kdl\"", 1, 1, "cannot include"),
        ("include \"config.kdl\"", 1, 1, "includes itself"),
    ] {
        let e = dir.load(text).unwrap_err();
        assert!(e.message.contains(message), "{text:?}: {e}");
        assert_eq!((e.line, e.column), (line, column), "{text:?}: {e}");
    }
    let e = dir.load("layout {\n  gap-inner 1\n").unwrap_err();
    assert!(e.line >= 1, "syntax errors are reported: {e}");
}

#[test]
fn includes_merge_in_order() {
    let dir = Dir::new("include");
    fs::write(dir.0.join("a.kdl"), "layout { gap-inner 1; gap-outer 1; }").unwrap();
    let config = dir.load("include \"a.kdl\"\nlayout { gap-inner 2; }").unwrap();
    assert_eq!((config.layout.gap_inner, config.layout.gap_outer), (2, 1));
    assert_eq!(config.files.len(), 2);

    fs::write(dir.0.join("a.kdl"), "\nlayout { nope 1; }").unwrap();
    let e = dir.load("include \"a.kdl\"").unwrap_err();
    assert!(e.file.ends_with("a.kdl") && e.line == 2, "{e}");
}

#[test]
fn effects_and_hooks() {
    let dir = Dir::new("effects");
    let config = dir
        .load(
            r#"
            appearance { blur { enabled #true; radius 5; passes 3; saturation 1.1; }; }
            animations {
                enabled #true
                window-open { duration-ms 120; curve 0.2 0.8 0.2 1; }
                workspace-switch { curve "linear"; }
            }
            night-light { temperature 3500; from "21:30"; to "06:00"; }
            screen-shader {
                enabled #true; file "looks/a.frag"; fps 0; pointer "plane"
                values { lines 0.5; Glow 1; lines 0.25; }
            }
            hook event="window-opened" app-id="^mpv$" { exec "a" "b"; exec-sh "c d"; }
            hook event="locked" { exec "e"; }
            binds { Mod+N { night-light "toggle"; }; }
            window-rule { match app-id="x"; blur #false; }
            layer-rule { match namespace="^waybar$"; match namespace="menu"; blur #true; }
            layer-rule { match namespace="menu"; corner-radius 8; }
            "#,
        )
        .unwrap();
    assert!(config.blur.enabled && config.blur.passes == 3 && config.blur.contrast == 1.0);
    let animations = config.animations;
    assert_eq!(animations.window_open.duration.as_millis(), 120);
    assert_eq!(animations.window_open.curve, Curve::Bezier([0.2, 0.8, 0.2, 1.0]));
    assert_eq!(animations.workspace_switch.curve, Curve::LINEAR);
    assert!(!animations.workspace_switch.duration.is_zero(), "keeps its default");
    assert_eq!(config.night_light.schedule, Some((21 * 60 + 30, 6 * 60)));
    let shader = &config.screen_shader;
    assert!(shader.enabled && shader.pointer_plane && shader.fps == 0.0);
    let file = shader.file.as_ref().unwrap();
    assert!(file.ends_with("looks/a.frag") && config.files.contains(file));
    assert_eq!(shader.values, [("Glow".to_string(), 1.0), ("lines".to_string(), 0.25)]);
    let usual = Config::builtin().screen_shader;
    assert!(!usual.enabled && usual.file.is_none() && !usual.pointer_plane);
    assert_eq!(config.hooks[0].commands, [vec!["a", "b"], vec!["sh", "-c", "c d"]]);
    assert!(config.hooks[0].matches("window-opened", Some("mpv")));
    assert!(!config.hooks[0].matches("window-opened", Some("foot")));
    assert!(!config.hooks[0].matches("window-opened", None));
    assert!(config.hooks[1].matches("locked", None));
    assert_eq!(config.rules_for("x", "").blur, Some(false));

    assert_eq!(config.layer_look("waybar"), LayerLook { blur: true, ..Default::default() });
    assert_eq!(
        config.layer_look("a-menu"),
        LayerLook { blur: true, corner_radius: 8, ..Default::default() }
    );
    assert_eq!(config.layer_look("wallpaper"), LayerLook::default());

    assert!(!config.profiler);
    assert!(dir.load("profiler on").unwrap().profiler);
    assert!(dir.load("profiler on").unwrap().profiler_panel);
    let counters = dir.load("profiler counters").unwrap();
    assert!(counters.profiler && !counters.profiler_panel);
    assert!(!dir.load("profiler \"on\"\nprofiler off").unwrap().profiler);

    for (text, message) in [
        ("profiler maybe", "on or off"),
        ("binds { Mod+Q { quit confirm=1; }; }", "#true or #false"),
        ("binds { Mod+Q { quit now=#true; }; }", "unexpected property"),
        ("layer-rule { blur #true; }", "needs a 'match'"),
        ("animations { window-open { curve 2 0 1 1; }; }", "x1 y1 x2 y2"),
        ("animations { window-open { curve \"bouncy\"; }; }", "ease-out"),
        ("animations { window-open { spring 0.8; }; }", "damping (0.2-1)"),
        ("animations { window-open { spring 1.5 800; }; }", "damping (0.2-1)"),
        ("animations { window-open { spring 1 800; duration-ms 9; }; }", "without 'duration-ms'"),
        ("night-light { from \"20:00\"; }", "both 'from' and 'to'"),
        ("screen-shader { pointer \"mouse\"; }", "\"shader\" or \"plane\""),
        ("screen-shader { values { lines \"dark\"; }; }", "a number from"),
        ("binds { Mod+C { screen-shader \"auto\"; }; }", "\"toggle\""),
        ("binds { Mod+C { profiler \"counters\"; }; }", "\"toggle\""),
        ("night-light { from \"24:00\"; to \"7:00\"; }", "21:30"),
        ("hook event=\"nothing\" { exec \"a\"; }", "window-opened"),
        ("hook event=\"locked\" { quit; }", "can only 'exec'"),
        ("hook event=\"locked\" app-id=\"a\" { exec \"a\"; }", "window events"),
    ] {
        let e = dir.load(text).unwrap_err();
        assert!(e.message.contains(message), "{text:?}: {e}");
    }
}

#[test]
fn optional_includes_may_be_missing() {
    let dir = Dir::new("optional");
    let text = "layout { gap-inner 2; }\ninclude \"theme.kdl\" optional=#true";
    let config = dir.load(text).unwrap();
    assert_eq!(config.layout.gap_inner, 2);
    assert!(config.files.iter().any(|f| f.ends_with("theme.kdl")), "still watched");
    fs::write(dir.0.join("theme.kdl"), "layout { gap-inner 3; }").unwrap();
    assert_eq!(dir.load(text).unwrap().layout.gap_inner, 3);
    fs::write(dir.0.join("theme.kdl"), "layout { nope 3; }").unwrap();
    assert!(dir.load(text).is_err(), "mistakes still count");
    assert!(dir.load("include \"theme.kdl\" maybe=#true").is_err());
}

#[test]
fn swipes_have_a_distance() {
    let dir = Dir::new("distance");
    assert_eq!(dir.load("").unwrap().workspace_distance, 350.0);
    let text = "gestures { workspace-distance 500; swipe-left fingers=3 { workspace-next; }; }";
    assert_eq!(dir.load(text).unwrap().workspace_distance, 500.0);
    assert!(dir.load("gestures { workspace-distance 5; }").is_err());
    let limit = |text: &str| dir.load(text).map(|c| c.swipe_speed_limit);
    assert_eq!(limit("").unwrap(), None);
    assert_eq!(limit("gestures { speed-limit 5; }").unwrap(), Some(5.0));
    assert_eq!(limit("gestures { speed-limit 7.5; }").unwrap(), Some(7.5));
    assert_eq!(limit("gestures { speed-limit 0; }").unwrap(), None);
    assert!(limit("gestures { speed-limit -1; }").is_err());
    assert!(limit("gestures { speed-limit \"fast\"; }").is_err());
}

#[test]
fn springs_replace_curves_and_the_other_way_around() {
    let dir = Dir::new("springs");
    let animations = |text: &str| dir.load(text).unwrap().animations;
    assert_eq!(animations("").workspace_switch.curve, Curve::SWIFT);
    let open = animations("animations { window-open { spring 1 400; }; }").window_open;
    assert_eq!(open, Animation::spring(1.0, 400.0));
    // Set in one file, and changed in a later one.
    let spring = "animations { workspace-switch { spring 1 400; }; }\n";
    let timed =
        animations(&format!("{spring}animations {{ workspace-switch {{ duration-ms 90; }}; }}"))
            .workspace_switch;
    assert_eq!((timed.duration.as_millis(), timed.curve), (90, Curve::SWIFT));
    let off = animations("animations { workspace-switch { duration-ms 0; }; }").workspace_switch;
    assert!(off.duration.is_zero());
}

#[test]
fn nothing_is_drawn_ahead_unless_asked_for() {
    let dir = Dir::new("ahead");
    assert!(!dir.load("").unwrap().draw_ahead);
    assert!(dir.load("draw-ahead #true").unwrap().draw_ahead);
    assert!(dir.load("draw-ahead 2").is_err());
}

#[test]
fn fresh_workspaces_are_off_unless_asked_for() {
    let dir = Dir::new("fresh");
    assert!(!dir.load("").unwrap().fresh_workspace_at_end);
    assert!(dir.load("workspaces { fresh-at-end #true; }").unwrap().fresh_workspace_at_end);
    assert!(dir.load("workspaces { fresh-at-start #true; }").is_err());
    assert!(dir.load("workspaces { fresh-at-end 3; }").is_err());
}

#[test]
fn rules_combine_and_later_ones_win() {
    let dir = Dir::new("rules");
    let config = dir
        .load(
            r#"
            window-rule { match app-id="^a$"; match title="popup"; floating #true; workspace 2; }
            window-rule { match app-id="^a$" title="big"; size 10 20; workspace 3; }
            "#,
        )
        .unwrap();
    assert_eq!(config.rules_for("b", "x"), RuleEffect::default());
    assert_eq!(config.rules_for("b", "a popup").floating, Some(true));
    let both = config.rules_for("a", "big one");
    assert_eq!((both.floating, both.size), (Some(true), Some((10, 20))));
    assert_eq!(both.workspace, Some(WorkspaceId(3)));
}

#[test]
fn mod_stands_for_a_real_modifier() {
    let written = Key::parse("Mod+Shift+X").unwrap().mods.normalized(ModKey::Super);
    let pressed = Mods { logo: true, shift: true, ..Mods::default() };
    assert_eq!(written, pressed.normalized(ModKey::Super));
    assert_ne!(written, pressed.normalized(ModKey::Alt));
}

#[test]
fn materials() {
    let dir = Dir::new("materials");
    let text = r#"
        appearance { blur { enabled #true; }; }
        material "glass" { values { bend 0.3; }; }
        material "water" { file "water.frag"; fps 20; }
        window-rule { match app-id="."; material "glass"; }
        window-rule { match app-id="^b$"; material "none"; }
        layer-rule { match namespace="bar"; material "water"; }
        layer-rule { match namespace="bare"; blur #false; }
        layer-rule { match namespace="barn"; material "none"; }
        "#;
    let config = dir.load(text).unwrap();
    assert_eq!(config.rules_for("a", "").material.as_deref(), Some("glass"));
    assert_eq!(config.rules_for("b", "").material.as_deref(), Some("none"));
    let bar = config.layer_look("bar");
    assert!(bar.blur && bar.material.as_deref() == Some("water"));
    assert!(!config.layer_look("bare").blur);
    let barn = config.layer_look("barn");
    assert!(barn.blur && barn.material.is_none());
    let used = config.used_materials();
    let names: Vec<_> = used.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["glass", "water"], "what no rule asks for is left alone");
    assert!(used[0].file.is_none() && used[0].values == [("bend".to_string(), 0.3)]);
    let file = used[1].file.as_ref().unwrap();
    assert!(used[1].fps == 20.0 && file.ends_with("water.frag") && config.files.contains(file));
    let off = dir.load(&text.replace("enabled #true", "enabled #false")).unwrap();
    assert!(off.used_materials().is_empty());
    assert!(Config::builtin().used_materials().is_empty());
    for (text, message) in [
        ("material { fps 1; }", "needs a name"),
        ("material \"none\"", "not one"),
        ("material \"mud\" { fps 1; }", "needs a 'file'"),
        ("material \"glass\" { blur 1; }", "unknown setting 'blur'"),
        ("window-rule { match app-id=\"x\"; material \"mud\"; }", "no such material"),
        ("layer-rule { match namespace=\"x\"; material \"mud\"; }", "no such material"),
    ] {
        let error = dir.load(text).unwrap_err().to_string();
        assert!(error.contains(message), "{text}: {error}");
    }
}
