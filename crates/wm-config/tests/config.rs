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
