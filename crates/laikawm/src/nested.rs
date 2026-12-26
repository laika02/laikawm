//! Runs laikawm as a window of a host compositor, through winit.
//!
//! The window is divided side by side among one or more simulated outputs,
//! which can be "unplugged" to exercise the same code as real hotplug.

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        renderer::{Frame, Renderer, damage::OutputDamageTracker, gles::GlesRenderer},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::Mode,
    reexports::{
        calloop::LoopHandle,
        winit::{dpi::LogicalSize, window::WindowAttributes},
    },
    utils::{Logical, Physical, Point, Size, Transform},
};

use crate::state::State;

/// More would be too narrow to be of use.
pub const MAX_OUTPUTS: u32 = 4;
/// The window surface's origin is at the bottom left.
const TRANSFORM: Transform = Transform::Flipped180;

pub struct Nested {
    pub window: WinitGraphicsBackend<GlesRenderer>,
    pub damage_tracker: OutputDamageTracker,
    /// Numbers of the connected outputs, from left to right.
    connected: Vec<u32>,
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
            WinitEvent::Redraw => state.redraw(),
            WinitEvent::CloseRequested => state.quit(),
            // The host swallows releases while we are unfocused.
            WinitEvent::Focus(focused) => state.host_focus_changed(focused),
        })
        .map_err(|e| anyhow!("winit source: {e}"))?;
    let damage_tracker =
        OutputDamageTracker::new(window.window_size(), window.scale_factor(), TRANSFORM);
    Ok(Nested { window, damage_tracker, connected: (1..=outputs).collect() })
}

impl Nested {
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
        self.backend.connected = numbers;
        self.arrange_nested_outputs();
        Ok(())
    }

    /// Fits the outputs to the window and to `connected`.
    pub fn arrange_nested_outputs(&mut self) {
        let window = &self.backend.window;
        let scale = window.scale_factor();
        self.backend.damage_tracker =
            OutputDamageTracker::new(window.window_size(), scale, TRANSFORM);
        let slots = self.backend.slots();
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
                Some(id) => self.configure_output(id, mode, scale, (x, 0)),
                None => self.connect_output(&slot.name, mode, scale, (x, 0)),
            }
            let screen = self.screens.iter().find(|s| s.output.name() == slot.name);
            x += screen.map_or(0, |s| s.rect().w);
        }
        self.outputs_changed();
    }

    /// Converts a position in the window to global coordinates.
    pub fn window_to_global(&self, at: Point<f64, Physical>) -> Option<Point<f64, Logical>> {
        let slots = self.backend.slots();
        let slot = slots.iter().rev().find(|s| at.x >= s.offset as f64).or(slots.first())?;
        let screen = self.screens.iter().find(|s| s.output.name() == slot.name)?;
        let scale = screen.output.current_scale().fractional_scale();
        let local = (at - Point::from((slot.offset as f64, 0.0))).to_logical(scale);
        let r = screen.rect();
        // Never quite reach the far edge: that belongs to the next output.
        let inside = |v: f64, length: i32| v.clamp(0.0, length as f64 - 0.01);
        Some((r.x as f64 + inside(local.x, r.w), r.y as f64 + inside(local.y, r.h)).into())
    }

    /// Draws all outputs. Returns false if nothing had changed on screen.
    pub fn render(&mut self) -> Result<bool> {
        let mut elements = Vec::new();
        for slot in self.backend.slots() {
            let index = self.screens.iter().position(|s| s.output.name() == slot.name);
            if let Some(index) = index {
                elements.extend(self.output_elements(index, (slot.offset, 0).into()));
            }
        }
        let background = self.settings.current.background;
        let Nested { window, damage_tracker, .. } = &mut self.backend;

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
            damage_tracker
                .render_output(renderer, &mut framebuffer, age, &elements, background)
                .map_err(|e| anyhow!("draw: {e}"))?
                .damage
                .cloned()
        };
        let Some(damage) = damage else {
            return Ok(false);
        };
        window.submit(Some(&damage)).map_err(|e| anyhow!("submit: {e}"))?;
        Ok(true)
    }
}
