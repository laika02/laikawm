//! A fragment shader over everything an output shows.
//!
//! The scene is drawn into a texture that is kept, so that only what changed is
//! drawn again. The output then shows that texture through the shader. As that
//! may move any pixel anywhere, it is always drawn as a whole.
//!
//! Captures do not come by here, and the lock screen is shown as it is. While
//! there is no shader, all that is left is to see that there is none.
//!
//! A bad one must not take the screen away for good: one that is far too slow is
//! switched off, and one that a session did not survive stays off in the next.

use std::{
    collections::HashMap,
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail};
use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Offscreen, Texture as _,
            damage::OutputDamageTracker,
            element::{Element, Id, Kind, RenderElement, RenderElementStates},
            gles::{
                GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                UniformName, UniformType,
            },
            utils::{CommitCounter, OpaqueRegions},
        },
    },
    render_elements,
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
};
use wm_config::{ScreenShader as Wanted, Switch};
use wm_core::OutputId;

use crate::{render::OutputElement, state::State};

/// No shader needs to be longer.
const LONGEST: u64 = 256 * 1024;
/// The one there is without naming a file.
const CRT: &str = include_str!("../../../config/shaders/crt.frag");
/// A frame that takes this long to get to the screen is one strike.
const FAR_TOO_SLOW: Duration = Duration::from_millis(100);
/// Strikes in a row, and it is off.
const STRIKES: u32 = 5;
/// After so many frames, it is trusted not to take the session down.
const TRIAL: u32 = 60;

/// What is known about it, whether there is one or not.
#[derive(Default)]
pub struct Shading {
    /// Set by hand, instead of as configured.
    forced: Option<bool>,
    /// Why it is not as wanted, if it is not.
    error: Option<String>,
}

pub struct ScreenShader {
    program: GlesTexProgram,
    /// What it was made from.
    source: String,
    rate: f64,
    /// Goes away by itself then.
    trial: Option<RegistrationToken>,
    strikes: u32,
    frames: u32,
    /// Whether the pointer goes through the shader, or on a plane of its own.
    pointer: bool,
    scenes: HashMap<OutputId, Scene>,
    clock: Option<Clock>,
}

/// For shaders that move by themselves.
struct Clock {
    began: Instant,
    /// How often they move in a second.
    rate: f64,
    timer: RegistrationToken,
}

impl Clock {
    /// How many times it was to move so far.
    fn ticks(&self) -> u64 {
        (self.began.elapsed().as_secs_f64() * self.rate) as u64
    }
}

/// What an output would show without the shader.
struct Scene {
    texture: GlesTexture,
    tracker: OutputDamageTracker,
    size: Size<i32, Physical>,
    scale: f64,
    id: Id,
    commit: CommitCounter,
    /// Of the clock, when it was last shown.
    ticks: u64,
}

render_elements! {
    pub Shown<=GlesRenderer>;
    Pointer = OutputElement,
    Scene = Pass,
}

/// A whole output, seen through the shader.
pub struct Pass {
    texture: GlesTexture,
    program: GlesTexProgram,
    uniforms: [Uniform<'static>; 3],
    id: Id,
    commit: CommitCounter,
    area: Rectangle<i32, Physical>,
}

impl Element for Pass {
    fn id(&self) -> &Id {
        &self.id
    }

    fn current_commit(&self) -> CommitCounter {
        self.commit
    }

    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.texture.size().to_f64())
    }

    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.area
    }

    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::from_slice(&[Rectangle::from_size(self.area.size)])
    }

    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for Pass {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.0,
            Some(&self.program),
            &self.uniforms,
        )
    }
}

impl Scene {
    fn new(renderer: &mut GlesRenderer, size: Size<i32, Physical>, scale: f64) -> Result<Self> {
        let extent: Size<i32, Buffer> = (size.w, size.h).into();
        let texture = renderer
            .create_buffer(Fourcc::Abgr8888, extent)
            .map_err(|e| anyhow!("texture: {e}"))?;
        let tracker = OutputDamageTracker::new(size, scale, Transform::Normal);
        let (id, commit) = (Id::new(), CommitCounter::default());
        Ok(Self { texture, tracker, size, scale, id, commit, ticks: 0 })
    }

    /// Brings the picture up to date.
    fn draw(
        &mut self,
        renderer: &mut GlesRenderer,
        elements: &[OutputElement],
        background: Color32F,
    ) -> Result<RenderElementStates> {
        let mut target = renderer.bind(&mut self.texture).map_err(|e| anyhow!("bind: {e}"))?;
        // A new tracker draws everything, whatever the age.
        let result = self
            .tracker
            .render_output(renderer, &mut target, 1, elements, background)
            .map_err(|e| anyhow!("draw: {e}"))?;
        if result.damage.is_some() {
            self.commit.increment();
        }
        Ok(result.states)
    }
}

/// The shader's text, with some of its constants set to other values.
pub fn with_values(source: &str, values: &[(String, f64)]) -> Result<String> {
    let mut lines: Vec<String> = source.lines().map(Into::into).collect();
    for (name, value) in values {
        let name = name.replace('-', "_");
        let place = lines.iter_mut().find_map(|line| {
            let rest = line.trim_start().strip_prefix("const float ")?;
            let (constant, rest) = rest.split_once('=')?;
            let (_, rest) = rest.split_once(';')?;
            let constant = constant.trim();
            let new = || format!("const float {constant} = {:?};{rest}", *value as f32);
            constant.eq_ignore_ascii_case(&name).then(new).map(|new| (line, new))
        });
        let (line, new) =
            place.with_context(|| format!("the shader has no 'const float' called '{name}'"))?;
        *line = new;
    }
    Ok(lines.join("\n") + "\n")
}

/// The text of a shader's file.
pub fn read_source(path: &Path) -> Result<String> {
    let about = std::fs::metadata(path).with_context(|| path.display().to_string())?;
    if !about.is_file() || about.len() > LONGEST {
        bail!("{}: not a file, or too long", path.display());
    }
    std::fs::read_to_string(path).with_context(|| path.display().to_string())
}

fn read(wanted: &Wanted) -> Result<String> {
    let Some(path) = &wanted.file else {
        return with_values(CRT, &wanted.values);
    };
    with_values(&read_source(path)?, &wanted.values).with_context(|| path.display().to_string())
}

/// There while a shader is new. If it is there at the start, the last session
/// did not get to the end of that.
fn marker() -> Option<PathBuf> {
    let home = || Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state"));
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
    let state = state.filter(|p| p.is_absolute()).or_else(home)?;
    Some(state.join("laikawm/shader-on-trial"))
}

fn mark() {
    let write = |path: &Path| {
        std::fs::create_dir_all(path.parent().unwrap_or(path))?;
        let mut file = std::fs::File::create(path)?;
        file.write_all(b"laikawm removes this once the screen shader has worked for a while.\n")?;
        // The next thing that happens may be the power button.
        file.sync_all()
    };
    if let Some(path) = marker()
        && let Err(e) = write(&path)
    {
        tracing::warn!("{}: {e}", path.display());
    }
}

fn unmark() {
    if let Some(path) = marker() {
        // Mostly it is not there.
        let _ = std::fs::remove_file(path);
    }
}

impl State {
    /// Starts, changes or stops the shader, as configured or set by hand.
    pub fn apply_shader(&mut self) {
        let wanted = self.settings.current.screen_shader.clone();
        self.events_dirty = true;
        self.shading.error = None;
        if !self.shading.forced.unwrap_or(wanted.enabled) {
            self.drop_shader();
            return;
        }
        // Whatever there was stays if this one is no good.
        if let Err(e) = self.set_shader(&wanted, None) {
            tracing::warn!("screen shader: {e:#}");
            self.shading.error = Some(format!("{e:#}"));
        }
    }

    /// The same when the session begins, unless that ended badly last time.
    pub fn start_shader(&mut self) {
        if self.settings.current.screen_shader.enabled && marker().is_some_and(|p| p.exists()) {
            let why = "off, as the last session ended soon after it came on; switch it on to retry";
            tracing::warn!("screen shader: {why}");
            self.shading = Shading { forced: Some(false), error: Some(why.into()) };
            return;
        }
        self.apply_shader();
    }

    /// The configuration has changed. What it now says about `enabled` counts,
    /// but only if that is what has changed.
    pub fn shader_reconfigured(&mut self, was_enabled: bool) {
        if self.settings.current.screen_shader.enabled != was_enabled {
            self.shading.forced = None;
        }
        if self.screen_shader.as_ref().is_some_and(|s| s.trial.is_some()) {
            return;
        }
        // Do not lose why it is off, unless there is something new to say.
        let error = self.shading.error.take();
        self.apply_shader();
        if self.shading.forced == Some(false) {
            self.shading.error = error;
        }
    }

    pub fn switch_shader(&mut self, switch: Switch) -> Result<(), String> {
        self.shading.forced = Some(match switch {
            Switch::On => true,
            Switch::Off => false,
            Switch::Toggle => self.screen_shader.is_none(),
        });
        self.apply_shader();
        match &self.shading.error {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }

    pub fn shader_state(&self) -> serde_json::Value {
        serde_json::json!({ "on": self.screen_shader.is_some(), "error": self.shading.error })
    }

    /// Shows everything through a shader for a while, whatever is configured.
    pub fn try_shader(&mut self, wanted: &Wanted, time: Duration) -> Result<()> {
        self.set_shader(wanted, Some(time))
    }

    /// Ends a trial early.
    pub fn end_trial(&mut self) {
        if self.screen_shader.as_ref().is_some_and(|s| s.trial.is_some()) {
            self.drop_shader();
            self.apply_shader();
        }
    }

    /// The same with a shader of our own.
    pub fn show_through(&mut self, source: &str, wanted: &Wanted, time: Duration) -> Result<()> {
        self.set_source(with_values(source, &wanted.values)?, wanted, Some(time))
    }

    fn set_shader(&mut self, wanted: &Wanted, time: Option<Duration>) -> Result<()> {
        self.set_source(read(wanted)?, wanted, time)
    }

    fn set_source(
        &mut self,
        source: String,
        wanted: &Wanted,
        time: Option<Duration>,
    ) -> Result<()> {
        // Only those that look at the clock need be drawn all the time.
        let rate = if source.contains("uniform float time;") { wanted.fps } else { 0.0 };
        if let Some(shader) = &mut self.screen_shader
            && time.is_none()
            && shader.trial.is_none()
            && (&shader.source, shader.rate) == (&source, rate)
        {
            shader.pointer = !wanted.pointer_plane;
            self.queue_redraw();
            return Ok(());
        }
        let uniforms = [
            UniformName::new("size", UniformType::_2f),
            UniformName::new("scale", UniformType::_1f),
            UniformName::new("time", UniformType::_1f),
        ];
        let program = self
            .backend
            .renderer()
            .compile_custom_texture_shader(&source, &uniforms)
            .map_err(|e| anyhow!("{e}; the log says more"))?;
        self.drop_shader();
        mark();
        let trial = time.map(|time| {
            self.loop_handle.insert_source(Timer::from_duration(time), |_, _, state| {
                // Returning Drop removes this timer.
                if let Some(shader) = &mut state.screen_shader {
                    shader.trial = None;
                }
                state.drop_shader();
                state.apply_shader();
                TimeoutAction::Drop
            })
        });
        let trial = trial.transpose().map_err(|e| anyhow!("timer: {e}"))?;
        self.screen_shader = Some(ScreenShader {
            program,
            source,
            rate,
            trial,
            strikes: 0,
            frames: 0,
            pointer: !wanted.pointer_plane,
            scenes: HashMap::new(),
            clock: None,
        });
        self.events_dirty = true;
        self.queue_redraw();
        if rate > 0.0 {
            let period = Duration::from_secs_f64(1.0 / rate);
            let tick = move |_, _: &mut (), state: &mut State| {
                let dark = state.backend.native().is_some_and(|n| !n.powered);
                if !dark && !state.lock.is_active() {
                    state.queue_redraw();
                }
                TimeoutAction::ToDuration(period)
            };
            let timer = self
                .loop_handle
                .insert_source(Timer::from_duration(period), tick)
                .map_err(|e| anyhow!("timer: {e}"))?;
            if let Some(shader) = &mut self.screen_shader {
                shader.clock = Some(Clock { began: Instant::now(), rate, timer });
            }
        }
        Ok(())
    }

    pub fn drop_shader(&mut self) {
        if let Some(shader) = self.screen_shader.take() {
            let timers = shader.trial.into_iter().chain(shader.clock.map(|c| c.timer));
            timers.for_each(|timer| self.loop_handle.remove(timer));
            unmark();
            self.events_dirty = true;
            self.queue_redraw();
            self.end_hdr();
        }
    }

    /// Something went wrong with it while it was on.
    fn give_up_shader(&mut self, why: String) {
        tracing::error!("no more screen shader: {why}");
        self.drop_shader();
        self.shading = Shading { forced: Some(false), error: Some(why) };
    }

    /// A frame got to the screen, this long after it was drawn.
    pub fn shader_shown(&mut self, took: Duration) {
        let Some(shader) = &mut self.screen_shader else {
            return;
        };
        shader.frames = shader.frames.saturating_add(1);
        shader.strikes = if took > FAR_TOO_SLOW { shader.strikes + 1 } else { 0 };
        if shader.frames == TRIAL {
            unmark();
        }
        if shader.strikes >= STRIKES {
            self.give_up_shader(format!("it was far too slow, {} ms a frame", took.as_millis()));
        }
        self.hdr_shown();
    }

    /// Draws a scene to be shown through the shader, and what to show instead
    /// of it, at `offset`. None if there is no shader, or not now.
    pub fn shade(
        &mut self,
        index: usize,
        offset: Point<i32, Physical>,
        elements: &mut Vec<OutputElement>,
    ) -> Option<(Vec<Shown>, RenderElementStates)> {
        let shader = self.screen_shader.as_mut()?;
        if self.lock.is_active() {
            // They show what the lock is to hide.
            shader.scenes.clear();
            return None;
        }
        let screen = &self.screens[index];
        let (id, size) = (screen.id, screen.pixels());
        let scale = screen.output.current_scale().fractional_scale();
        let background = self.clear_color();
        let shader = self.screen_shader.as_mut()?;
        let renderer = self.backend.renderer();
        let mut shown = Vec::new();
        if !shader.pointer {
            let pointer = elements.extract_if(.., |e| e.kind() == Kind::Cursor);
            shown.extend(pointer.map(Shown::Pointer));
        }
        let kept = shader.scenes.remove(&id).filter(|s| s.size == size && s.scale == scale);
        let drawn = kept.map_or_else(|| Scene::new(renderer, size, scale), Ok).and_then(|mut s| {
            let states = s.draw(renderer, elements, background)?;
            Ok((s, states))
        });
        let (mut scene, states) = match drawn {
            Ok(drawn) => drawn,
            Err(e) => {
                let pointer = shown.into_iter().filter_map(|s| match s {
                    Shown::Pointer(e) => Some(e),
                    _ => None,
                });
                elements.splice(0..0, pointer);
                self.give_up_shader(format!("{e:#}"));
                return None;
            }
        };
        let ticks = shader.clock.as_ref().map_or(0, Clock::ticks);
        if std::mem::replace(&mut scene.ticks, ticks) != ticks {
            scene.commit.increment();
        }
        let time = shader.clock.as_ref().map_or(0.0, |c| ticks as f64 / c.rate);
        shown.push(Shown::Scene(Pass {
            texture: scene.texture.clone(),
            program: shader.program.clone(),
            uniforms: [
                Uniform::new("size", [size.w as f32, size.h as f32]),
                Uniform::new("scale", scale as f32),
                Uniform::new("time", time as f32),
            ],
            id: scene.id.clone(),
            commit: scene.commit,
            area: Rectangle::new(offset, size),
        }));
        shader.scenes.insert(id, scene);
        Some((shown, states))
    }

    /// Draws the scenes afresh, as when styles have changed.
    pub fn forget_scenes(&mut self) {
        if let Some(shader) = &mut self.screen_shader {
            shader.scenes.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_replace_constants_and_nothing_else() {
        let same = with_values(CRT, &[]).unwrap();
        assert_eq!(same, CRT);
        let changed = with_values(CRT, &[("lines".into(), 0.0), ("Glow".into(), 1.0)]).unwrap();
        assert!(changed.contains("const float LINES = 0.0;    // how dark"));
        assert!(changed.contains("const float GLOW = 1.0;"));
        let others = |text: &str| -> Vec<String> {
            let skip = |l: &&str| !l.contains("float LINES") && !l.contains("float GLOW");
            text.lines().filter(skip).map(Into::into).collect()
        };
        assert_eq!(others(&changed), others(CRT));
        for unknown in ["line", "tex", "", "scale"] {
            assert!(with_values(CRT, &[(unknown.into(), 1.0)]).is_err(), "{unknown}");
        }
        let odd = with_values("  const float A_B=1.;\n", &[("a-b".into(), -2.5)]).unwrap();
        assert_eq!(odd, "const float A_B = -2.5;\n");
    }
}
