//! Connected outputs: the model's and the protocol's view of each, together.
//!
//! Nothing here knows which backend an output belongs to.

use std::time::Duration;

use smithay::{
    desktop::{layer_map_for_output, space::SpaceElement},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Point, Rectangle, Transform},
    wayland::{
        compositor::{send_surface_state, with_states},
        fractional_scale::with_fractional_scale,
    },
};
use wm_core::{OutputId, Rect, WindowId, WindowKind};

use crate::state::State;

/// How long a withdrawn global stays valid for clients that bind it late.
const GLOBAL_GRACE: Duration = Duration::from_secs(5);

pub struct Screen {
    pub id: OutputId,
    pub output: Output,
    global: GlobalId,
}

impl Screen {
    /// Its rectangle in global logical coordinates.
    pub fn rect(&self) -> Rect {
        let (at, size) = (self.output.current_location(), self.size());
        Rect::new(at.x, at.y, size.0, size.1)
    }

    fn size(&self) -> (i32, i32) {
        let scale = self.output.current_scale().fractional_scale();
        let mode = self.output.current_mode().map(|m| m.size).unwrap_or_default();
        let size = mode.to_f64().to_logical(scale).to_i32_floor::<i32>();
        (size.w.max(1), size.h.max(1))
    }
}

fn overlap(a: Rect, b: Rect) -> Option<Rect> {
    let (x, y) = (a.x.max(b.x), a.y.max(b.y));
    let (right, bottom) = ((a.x + a.w).min(b.x + b.w), (a.y + a.h).min(b.y + b.h));
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

impl State {
    pub fn screen(&self, id: OutputId) -> Option<&Screen> {
        self.screens.iter().find(|s| s.id == id)
    }

    pub fn screen_at(&self, at: Point<f64, Logical>) -> Option<&Screen> {
        self.screens.iter().find(|s| s.rect().contains(at.x, at.y))
    }

    /// The focused screen first, then the others.
    pub fn screens_by_focus(&self) -> impl Iterator<Item = &Screen> {
        let focused = self.model.focused_output();
        let (first, rest): (Vec<_>, Vec<_>) = self.screens.iter().partition(|s| s.id == focused);
        first.into_iter().chain(rest)
    }

    pub fn connect_output(&mut self, name: &str, mode: Mode, scale: f64, at: (i32, i32)) {
        let output = Output::new(
            name.into(),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "laikawm".into(),
                model: "nested".into(),
                serial_number: "Unknown".into(),
            },
        );
        let state = (Some(mode), Some(Transform::Normal), Some(Scale::Fractional(scale)));
        output.change_current_state(state.0, state.1, state.2, Some(at.into()));
        output.set_preferred(mode);
        let global = output.create_global::<State>(&self.display_handle);
        let mut screen = Screen { id: OutputId(0), output, global };
        screen.id = self.model.add_output(name, screen.rect());
        tracing::info!(name, "output connected");
        self.screens.push(screen);
    }

    /// Changes an output's mode, scale or position.
    pub fn configure_output(&mut self, id: OutputId, mode: Mode, scale: f64, at: (i32, i32)) {
        let Some(screen) = self.screens.iter().find(|s| s.id == id) else {
            return;
        };
        let scale = Some(Scale::Fractional(scale));
        screen.output.change_current_state(Some(mode), None, scale, Some(at.into()));
        screen.output.set_preferred(mode);
        let rect = screen.rect();
        self.model.set_output_rect(id, rect);
    }

    pub fn disconnect_output(&mut self, id: OutputId) {
        let Some(index) = self.screens.iter().position(|s| s.id == id) else {
            return;
        };
        self.cancel_drag();
        let Screen { output, global, .. } = self.screens.remove(index);
        tracing::info!(name = output.name(), "output disconnected");
        for mapped in self.windows.values() {
            mapped.window.output_leave(&output);
        }
        // Bars and wallpapers belong to their output; clients open new ones.
        let layers: Vec<_> = layer_map_for_output(&output).layers().cloned().collect();
        for layer in layers {
            if self.focused_layer.as_ref() == Some(&layer) {
                self.focused_layer = None;
            }
            layer.layer_surface().send_close();
            layer_map_for_output(&output).unmap_layer(&layer);
        }
        self.model.remove_output(id);

        // Removing the global at once would kill clients that are just
        // binding it.
        self.display_handle.disable_global::<State>(global.clone());
        let timer = Timer::from_duration(GLOBAL_GRACE);
        let armed = self.loop_handle.insert_source(timer, move |_, _, state| {
            state.display_handle.remove_global::<State>(global.clone());
            TimeoutAction::Drop
        });
        if let Err(e) = armed {
            tracing::warn!("output global stays behind: {e}");
        }
    }

    /// To be called after connecting, configuring or disconnecting outputs.
    pub fn outputs_changed(&mut self) {
        for screen in &self.screens {
            layer_map_for_output(&screen.output).arrange();
        }
        for mapped in self.windows.values() {
            let output = self.screen(mapped.output).or(self.screens.first());
            let Some(scale) = output.map(|s| s.output.current_scale()) else {
                continue;
            };
            mapped.window.with_surfaces(|surface, data| {
                send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
                with_fractional_scale(data, |f| f.set_preferred_scale(scale.fractional_scale()));
            });
        }
        self.layers_changed();
        self.sync();
    }

    /// Tells a window's surfaces which outputs they are visible on.
    pub fn update_window_outputs(&self) {
        for mapped in self.windows.values() {
            let c = mapped.content();
            for screen in &self.screens {
                match overlap(c, screen.rect()).filter(|_| mapped.visible) {
                    Some(r) => {
                        let at = Point::from((r.x - c.x, r.y - c.y));
                        let part = Rectangle::new(at, (r.w, r.h).into());
                        mapped.window.output_enter(&screen.output, part);
                    }
                    None => mapped.window.output_leave(&screen.output),
                }
            }
        }
    }

    /// Sends the scale to a new surface; clients then draw at native
    /// resolution. Windows open on the focused output.
    pub fn announce_scale(&self, surface: &WlSurface) {
        let Some(screen) = self.screens_by_focus().next() else {
            return;
        };
        let scale = screen.output.current_scale();
        with_states(surface, |data| {
            send_surface_state(surface, data, scale.integer_scale(), Transform::Normal);
            with_fractional_scale(data, |f| f.set_preferred_scale(scale.fractional_scale()));
        });
    }

    /// Windows to draw on an output, bottom to top: its own, then floating
    /// ones that reach over from others, unless something is fullscreen.
    pub fn stack_on(&self, screen: &Screen) -> Vec<WindowId> {
        let find = |id: &WindowId| self.windows.get(id);
        let own = |id: &&WindowId| find(id).is_some_and(|m| m.output == screen.id);
        let mut stack: Vec<_> = self.stack.iter().filter(own).copied().collect();
        if !self.fullscreen_on(screen.id) {
            stack.extend(self.stack.iter().filter(|id| {
                find(id).is_some_and(|m| {
                    m.output != screen.id
                        && m.kind == WindowKind::Floating
                        && overlap(m.rect, screen.rect()).is_some()
                })
            }));
        }
        stack
    }

    /// Whether a fullscreen window covers the bar and wallpaper.
    pub fn fullscreen_on(&self, id: OutputId) -> bool {
        self.stack
            .iter()
            .filter_map(|w| self.windows.get(w))
            .any(|m| m.output == id && m.kind == WindowKind::Fullscreen)
    }

    /// Answers the frame callbacks of everything visible on an output.
    pub fn send_frames(&self) {
        let now = self.start.elapsed();
        let pace = Some(Duration::ZERO);
        for screen in &self.screens {
            let output = &screen.output;
            let (above, below) = self.shown_layers(screen.id);
            let map = layer_map_for_output(output);
            for layer in above.iter().chain(below).flat_map(|l| map.layers_on(*l)) {
                layer.send_frame(output, now, pace, |_, _| Some(output.clone()));
            }
            for mapped in self.windows.values().filter(|m| m.visible && m.output == screen.id) {
                mapped.window.send_frame(output, now, pace, |_, _| Some(output.clone()));
            }
        }
    }
}
