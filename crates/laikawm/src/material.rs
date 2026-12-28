//! What translucent windows are made of: shaders that draw their background.
//!
//! A material is one function, `vec3 material(vec2 p)`. It takes the place of
//! the last step of the blur, so all that goes before, the shared wallpaper
//! included, is the same with and without. Around it we put what it may use,
//! and what it must not get wrong: round corners, fading and staying opaque.
//!
//! Only materials that a rule asks for are read and compiled. One that is no
//! good leaves the plain blur.

use std::{
    borrow::Cow,
    cell::Cell,
    collections::{BTreeMap, HashMap},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use calloop::{
    LoopHandle, RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::backend::renderer::{
    gles::{GlesTexProgram, Uniform, UniformName, UniformType},
    utils::CommitCounter,
};
use wm_config::Material as Wanted;

use crate::{
    effects::material_source,
    shader::{read_source, with_values},
    state::State,
};

const FROSTED: &str = include_str!("../../../config/materials/frosted.frag");
const GLASS: &str = include_str!("../../../config/materials/glass.frag");

struct Material {
    program: GlesTexProgram,
    /// What it was made from.
    source: String,
    /// How often it moves in a second.
    rate: f64,
    /// Looks different with focus.
    focus: bool,
}

pub struct Materials {
    made: HashMap<String, Material>,
    /// Why some are not there.
    errors: BTreeMap<String, String>,
    began: Instant,
    /// The rate of the fastest one drawn since this was last looked at.
    moving: Cell<f64>,
    timer: Option<RegistrationToken>,
}

impl Default for Materials {
    fn default() -> Self {
        Self {
            made: HashMap::new(),
            errors: BTreeMap::new(),
            began: Instant::now(),
            moving: Cell::new(0.0),
            timer: None,
        }
    }
}

/// A material as one window shows it.
#[derive(Clone)]
pub struct Worn {
    pub program: GlesTexProgram,
    scale: f32,
    time: f32,
    focused: bool,
    /// Of the clock, for those that look at it.
    pub ticks: Option<CommitCounter>,
}

impl Worn {
    pub fn uniforms(&self, usual: &[Uniform<'static>]) -> Vec<Uniform<'static>> {
        let mut all = usual.to_vec();
        all.push(Uniform::new("scale", self.scale));
        all.push(Uniform::new("time", self.time));
        all.push(Uniform::new("focused", if self.focused { 1.0f32 } else { 0.0 }));
        all
    }

    /// Sets elements apart that look different, though nothing below or above
    /// them changes.
    pub fn namespace(worn: Option<&Self>) -> usize {
        worn.map_or(1, |w| if w.focused { 3 } else { 2 })
    }
}

fn ticks(elapsed: Duration, rate: f64) -> u64 {
    (elapsed.as_secs_f64() * rate) as u64
}

/// The whole shader for a material.
fn source(wanted: &Wanted) -> Result<String> {
    let text: Cow<str> = match (&wanted.file, wanted.name.as_str()) {
        (Some(path), _) => read_source(path)?.into(),
        (None, "frosted") => FROSTED.into(),
        (None, "glass") => GLASS.into(),
        (None, name) => bail!("there is no '{name}'"),
    };
    let whole = |c: char| !c.is_alphanumeric() && c != '_';
    if text.contains("#version") || text.split(whole).any(|word| word == "main") {
        bail!("a material is only a function, 'vec3 material(vec2 p)', without 'main'");
    }
    Ok(material_source(&with_values(&text, &wanted.values)?))
}

impl Materials {
    /// The one with this name, for a window. None is the plain blur.
    pub fn wear(&self, name: Option<&str>, scale: f64, focused: bool) -> Option<Worn> {
        let material = self.made.get(name?)?;
        let rate = material.rate;
        let ticks = (rate > 0.0).then(|| ticks(self.began.elapsed(), rate));
        self.moving.set(self.moving.get().max(rate));
        Some(Worn {
            program: material.program.clone(),
            scale: scale as f32,
            time: ticks.map_or(0.0, |t| t as f64 / rate) as f32,
            focused: focused && material.focus,
            ticks: ticks.map(|t| CommitCounter::from(t as usize)),
        })
    }

    /// After drawing: sees to it that what moves is drawn again. There is no
    /// timer while nothing does.
    pub fn keep_moving(&mut self, handle: &LoopHandle<'static, State>) {
        let rate = self.moving.replace(0.0);
        if rate <= 0.0 || self.timer.is_some() {
            return;
        }
        let elapsed = self.began.elapsed();
        let next = Duration::from_secs_f64((ticks(elapsed, rate) + 1) as f64 / rate);
        // A little late rather than just before the time.
        let timer = Timer::from_duration(next.saturating_sub(elapsed) + Duration::from_millis(1));
        let armed = handle.insert_source(timer, |_, _, state| {
            state.materials.timer = None;
            let dark = state.backend.native().is_some_and(|n| !n.powered);
            if !dark && !state.lock.is_active() {
                state.queue_redraw();
            }
            TimeoutAction::Drop
        });
        self.timer = armed.ok();
    }
}

impl State {
    /// Gets the materials that the configuration uses, and forgets others.
    pub fn apply_materials(&mut self) {
        self.events_dirty = true;
        let mut old = std::mem::take(&mut self.materials.made);
        self.materials.errors.clear();
        if self.shaders.is_none() {
            return;
        }
        for wanted in self.settings.current.used_materials() {
            let made = source(&wanted).and_then(|source| {
                let rate = if source.contains("uniform float time;") { wanted.fps } else { 0.0 };
                if let Some(same) = old.remove(&wanted.name).filter(|m| m.source == source) {
                    return Ok(Material { rate, ..same });
                }
                let name = UniformName::new;
                let uniforms = [
                    name("tex_size", UniformType::_2f),
                    name("src", UniformType::_4f),
                    name("dst", UniformType::_4f),
                    name("window", UniformType::_2f),
                    name("radius", UniformType::_1f),
                    name("reach", UniformType::_2f),
                    name("inset", UniformType::_2f),
                    name("adjust", UniformType::_3f),
                    name("scale", UniformType::_1f),
                    name("time", UniformType::_1f),
                    name("focused", UniformType::_1f),
                ];
                let program = self
                    .backend
                    .renderer()
                    .compile_custom_texture_shader(&source, &uniforms)
                    .map_err(|e| anyhow!("{e}; the log says more"))?;
                let focus = source.contains("uniform float focused;");
                Ok(Material { program, source, rate, focus })
            });
            let about =
                || wanted.file.as_ref().map_or_else(String::new, |p| p.display().to_string());
            match made.with_context(about) {
                Ok(material) => drop(self.materials.made.insert(wanted.name, material)),
                Err(e) => {
                    tracing::warn!("material \"{}\": {e:#}", wanted.name);
                    self.materials.errors.insert(wanted.name, format!("{e:#}"));
                }
            }
        }
        self.queue_redraw();
    }

    /// Those in use, each with what is wrong with it, if anything is.
    pub fn material_state(&self) -> serde_json::Value {
        let good = self.materials.made.keys().map(|n| (n.clone(), serde_json::Value::Null));
        let bad = self.materials.errors.iter().map(|(n, e)| (n.clone(), e.as_str().into()));
        good.chain(bad).collect::<serde_json::Map<_, _>>().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wanted(name: &str, values: &[(&str, f64)]) -> Wanted {
        let values = values.iter().map(|(n, v)| (n.to_string(), *v)).collect();
        Wanted { name: name.into(), file: None, fps: 0.0, values }
    }

    #[test]
    fn built_in_ones_exist_and_take_values() {
        for name in Wanted::BUILT_IN {
            let text = source(&wanted(name, &[("tint", -0.5)])).unwrap();
            assert!(text.contains("const float TINT = -0.5;"), "{name}");
            assert_eq!(text.matches("void main").count(), 1, "{name}");
            assert!(source(&wanted(name, &[("taste", 1.0)])).is_err(), "{name}");
        }
        assert!(source(&wanted("mud", &[])).is_err());
    }
}
