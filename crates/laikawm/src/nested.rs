//! Runs laikawm as a window of a host compositor, through winit.
//!
//! The window is divided side by side among one or more simulated outputs,
//! which can be "unplugged" to exercise the same code as real hotplug.

use std::time::Duration;

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        renderer::{
            Frame, Renderer, damage::OutputDamageTracker, element::RenderElementStates,
            gles::GlesRenderer,
        },
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Subpixel},
    reexports::{
        calloop::{
            LoopHandle,
            timer::{TimeoutAction, Timer},
        },
        wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind,
        winit::{dpi::LogicalSize, window::WindowAttributes},
    },
    utils::{Logical, Physical, Point, Size, Transform},
    wayland::presentation::Refresh,
};

use crate::{outputs::Identity, state::State};

/// More would be too narrow to be of use.
pub const MAX_OUTPUTS: u32 = 4;
/// The window surface's origin is at the bottom left.
const TRANSFORM: Transform = Transform::Flipped180;

pub struct Nested {
    pub window: WinitGraphicsBackend<GlesRenderer>,
    pub damage_tracker: OutputDamageTracker,
    /// Numbers of the connected outputs, from left to right.
    connected: Vec<u32>,
    redraw_queued: bool,
    frame_timer_armed: bool,
}

/// An output's share of the window.
struct Slot {
    name: String,
    offset: i32,
    size: Size<i32, Physical>,
}

pub fn init(handle: &LoopHandle<'static, State>, outputs: u32) -> Result<Nested> {
    let attributes = WindowAttributes::default()
        .with_surface_size(LogicalSize::new(1280.0, 800.0))
        .with_title("laikawm (nested)");
    let (window, source) = winit::init_from_attributes::<GlesRenderer>(attributes)
        .map_err(|e| anyhow!("cannot open the nested window: {e}"))?;
    handle
        .insert_source(source, |event, _, state| match event {
            WinitEvent::Resized { .. } => state.arrange_nested_outputs(),
            WinitEvent::Input(event) => state.process_input(event),
            WinitEvent::Redraw => state.redraw_nested(),
            WinitEvent::CloseRequested => state.quit(),
            // The host swallows releases while we are unfocused.
            WinitEvent::Focus(false) => state.release_input(),
            WinitEvent::Focus(true) => {}
        })
        .map_err(|e| anyhow!("winit source: {e}"))?;
    let damage_tracker =
        OutputDamageTracker::new(window.window_size(), window.scale_factor(), TRANSFORM);
    Ok(Nested {
        window,
        damage_tracker,
        connected: (1..=outputs).collect(),
        redraw_queued: false,
        frame_timer_armed: false,
    })
}

impl Nested {
    pub fn is_redraw_queued(&self) -> bool {
        self.redraw_queued
    }

    pub fn queue_redraw(&mut self) {
        if !self.redraw_queued {
            self.redraw_queued = true;
            self.window.window().request_redraw();
        }
    }

    fn slots(&self) -> Vec<Slot> {
        let (size, n) = (self.window.window_size(), self.connected.len() as i32);
        let edge = |i: i32| size.w * i / n;
        self.connected
            .iter()
            .zip(0..)
            .map(|(number, i)| Slot {
                name: format!("NESTED-{number}"),
                offset: edge(i),
                size: (edge(i + 1) - edge(i), size.h).into(),
            })
            .collect()
    }
}

impl State {
    /// Plugs in and unplugs outputs until exactly these are connected.
    pub fn set_nested_outputs(&mut self, mut numbers: Vec<u32>) -> Result<(), String> {
        numbers.sort();
        numbers.dedup();
        if numbers.iter().any(|n| !(1..=MAX_OUTPUTS).contains(n)) {
            return Err(format!("outputs are numbered from 1 to {MAX_OUTPUTS}"));
        }
        let Some(nested) = self.backend.nested() else {
            return Err("only nested sessions have simulated outputs".into());
        };
        nested.connected = numbers;
        self.arrange_nested_outputs();
        Ok(())
    }

    /// Fits the outputs to the window and to `connected`.
    pub fn arrange_nested_outputs(&mut self) {
        let Some(nested) = self.backend.nested() else {
            return;
        };
        let window = &nested.window;
        let scale = window.scale_factor();
        nested.damage_tracker = OutputDamageTracker::new(window.window_size(), scale, TRANSFORM);
        let slots = nested.slots();
        let gone: Vec<_> = self
            .screens
            .iter()
            .filter(|s| !slots.iter().any(|slot| slot.name == s.output.name()))
            .map(|s| s.id)
            .collect();
        for id in gone {
            self.disconnect_output(id);
        }
        let mut x = 0;
        for slot in slots {
            let mode = Mode { size: slot.size, refresh: 60_000 };
            let known = self.screens.iter().find(|s| s.output.name() == slot.name).map(|s| s.id);
            match known {
                Some(id) => self.configure_output(id, mode, scale, Transform::Normal, (x, 0)),
                None => {
                    let identity = Identity {
                        make: "laikawm".into(),
                        model: "nested".into(),
                        serial: "Unknown".into(),
                        size_mm: (0, 0),
                        subpixel: Subpixel::Unknown,
                    };
                    self.connect_output(
                        &slot.name,
                        identity,
                        mode,
                        scale,
                        Transform::Normal,
                        (x, 0),
                    );
                }
            }
            let screen = self.screens.iter().find(|s| s.output.name() == slot.name);
            x += screen.map_or(0, |s| s.rect().w);
        }
        self.outputs_changed();
    }

    /// Converts a position in the window to global coordinates.
    pub fn window_to_global(&mut self, at: Point<f64, Physical>) -> Option<Point<f64, Logical>> {
        let slots = self.backend.nested()?.slots();
        let slot = slots.iter().rev().find(|s| at.x >= s.offset as f64).or(slots.first())?;
        let screen = self.screens.iter().find(|s| s.output.name() == slot.name)?;
        let scale = screen.output.current_scale().fractional_scale();
        let local = (at - Point::from((slot.offset as f64, 0.0))).to_logical(scale);
        let r = screen.rect();
        // Never quite reach the far edge: that belongs to the next output.
        let inside = |v: f64, length: i32| v.clamp(0.0, length as f64 - 0.01);
        Some((r.x as f64 + inside(local.x, r.w), r.y as f64 + inside(local.y, r.h)).into())
    }

    fn redraw_nested(&mut self) {
        if let Some(nested) = self.backend.nested() {
            nested.redraw_queued = false;
        }
        self.settle_animations();
        let ids: Vec<_> = self.screens.iter().map(|s| s.id).collect();
        let animating = self.is_animating();
        let primary_name = self.screens.first().map(|s| s.output.name());
        if let Some(profiler) = &mut self.profiler {
            if let Some(name) = &primary_name {
                profiler.record_attempt(name);
            }
            profiler.begin(self.backend.renderer(), animating);
        }
        let began = std::time::Instant::now();
        let result = self.render_nested();
        if matches!(result, Ok(true)) {
            self.shader_shown(began.elapsed());
        }
        // The host does not say how often it refreshes, nor when.
        if let (Some(profiler), Some(name)) = (&mut self.profiler, primary_name.as_deref()) {
            match &result {
                Ok(true) => {
                    let refresh = Duration::from_micros(16_667);
                    profiler.end(self.backend.renderer(), name, refresh, false);
                }
                Ok(false) => profiler.record_unchanged(name),
                Err(_) => profiler.record_failed(name),
            }
        }
        match &result {
            Ok(true) => {
                for (index, id) in ids.iter().enumerate() {
                    self.send_frames(*id);
                    let mut feedback =
                        self.presentation_feedback(index, &RenderElementStates::default());
                    // The host does not tell us when it was really shown.
                    let (now, unknown) = (self.clock.now(), Refresh::Unknown);
                    feedback.presented(now, unknown, 0, Kind::empty());
                }
            }
            // Nothing was presented, so nothing paces us: answer frame
            // callbacks one refresh later, or clients would spin.
            Ok(false) => {
                let Some(nested) = self.backend.nested() else {
                    return;
                };
                if !std::mem::replace(&mut nested.frame_timer_armed, true) {
                    let timer = Timer::from_duration(Duration::from_micros(16_667));
                    let armed = self.loop_handle.insert_source(timer, move |_, _, state| {
                        if let Some(nested) = state.backend.nested() {
                            nested.frame_timer_armed = false;
                        }
                        ids.iter().for_each(|id| state.send_frames(*id));
                        if state.is_animating() {
                            state.queue_redraw();
                        }
                        TimeoutAction::Drop
                    });
                    nested.frame_timer_armed = armed.is_ok();
                }
            }
            Err(e) => tracing::error!("render failed: {e:#}"),
        }
        if result.is_ok() && self.lock.is_active() {
            let ids: Vec<_> = self.screens.iter().map(|s| s.id).collect();
            ids.into_iter().for_each(|id| self.lock_shown(id));
        }
        self.serve_captures();
        self.popups.cleanup();
        if matches!(result, Ok(true)) && self.is_animating() {
            self.queue_redraw();
        }
    }

    /// Draws all outputs. Returns false if nothing had changed on screen.
    fn render_nested(&mut self) -> Result<bool> {
        let mut elements = Vec::new();
        let mut shaded = Vec::new();
        for slot in self.backend.nested().map(|n| n.slots()).unwrap_or_default() {
            let index = self.screens.iter().position(|s| s.output.name() == slot.name);
            if let Some(index) = index {
                let offset = (slot.offset, 0).into();
                if self.screen_shader.is_some() {
                    let mut scene = self.output_elements(index, (0, 0).into(), true);
                    if let Some((shown, _)) = self.shade(index, offset, &mut scene) {
                        shaded.extend(shown);
                        continue;
                    }
                }
                elements.extend(self.output_elements(index, offset, true));
            }
        }
        if let Some(profiler) = &mut self.profiler {
            profiler.prepared();
        }
        let background = self.clear_color();
        let Some(Nested { window, damage_tracker, .. }) = self.backend.nested() else {
            return Ok(false);
        };

        // The buffer age can only be queried while the EGL surface is current,
        // and importing client buffers above made the context current without
        // it. Beginning an empty frame binds the surface again.
        {
            let size = window.window_size();
            let (renderer, mut framebuffer) = window.bind().map_err(|e| anyhow!("bind: {e}"))?;
            // Nothing was drawn, so there is nothing to wait for.
            let _sync = renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .and_then(|frame| frame.finish())
                .map_err(|e| anyhow!("begin frame: {e}"))?;
        }
        let age = window.buffer_age().unwrap_or(0);
        let damage = {
            let (renderer, mut framebuffer) = window.bind().map_err(|e| anyhow!("bind: {e}"))?;
            // Either all outputs go through a shader, or none.
            if shaded.is_empty() {
                damage_tracker
                    .render_output(renderer, &mut framebuffer, age, &elements, background)
                    .map_err(|e| anyhow!("draw: {e}"))?
                    .damage
                    .cloned()
            } else {
                damage_tracker
                    .render_output(renderer, &mut framebuffer, age, &shaded, background)
                    .map_err(|e| anyhow!("draw: {e}"))?
                    .damage
                    .cloned()
            }
        };
        let Some(damage) = damage else {
            return Ok(false);
        };
        window.submit(Some(&damage)).map_err(|e| anyhow!("submit: {e}"))?;
        Ok(true)
    }
}
