//! Connected outputs: the model's and the protocol's view of each, together.
//!
//! Nothing here knows which backend an output belongs to.

use std::time::Duration;

use smithay::{
    desktop::{layer_map_for_output, space::SpaceElement, utils::send_frames_surface_tree},
    input::pointer::CursorImageStatus,
    output::{Mode, Output, Scale, Subpixel},
    reexports::{
        calloop::timer::{TimeoutAction, Timer},
        wayland_server::{backend::GlobalId, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Physical, Point, Rectangle, Size, Transform},
    wayland::{
        compositor::{send_surface_state, with_states},
        fractional_scale::with_fractional_scale,
        session_lock::LockSurface,
    },
};
use wm_core::{OutputId, Rect, WindowId, WindowKind};

use crate::state::{MappedWindow, State};

/// How long a withdrawn global stays valid for clients that bind it late.
const GLOBAL_GRACE: Duration = Duration::from_secs(5);

pub struct Screen {
    pub id: OutputId,
    pub output: Output,
    global: GlobalId,
    pub lock_surface: Option<LockSurface>,
    /// A frame that hides the session has reached it since locking began.
    pub shows_lock: bool,
}

/// What a display says about itself.
pub struct Identity {
    pub make: String,
    pub model: String,
    pub serial: String,
    pub size_mm: (u32, u32),
    pub subpixel: Subpixel,
}

impl Screen {
    /// Its size in pixels, the way it is looked at.
    pub fn pixels(&self) -> Size<i32, Physical> {
        let mode = self.output.current_mode().map(|m| m.size).unwrap_or_default();
        self.output.current_transform().transform_size(mode)
    }

    /// Its rectangle in global logical coordinates.
    pub fn rect(&self) -> Rect {
        let (at, size) = (self.output.current_location(), self.size());
        Rect::new(at.x, at.y, size.0, size.1)
    }

    fn size(&self) -> (i32, i32) {
        let scale = self.output.current_scale().fractional_scale();
        let size = self.pixels().to_f64().to_logical(scale).to_i32_floor::<i32>();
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

    pub fn connect_output(
        &mut self,
        name: &str,
        identity: Identity,
        mode: Mode,
        scale: f64,
        transform: Transform,
        at: (i32, i32),
    ) {
        let output = Output::new(name.into(), identity.properties());
        let state = (Some(mode), Some(transform), Some(Scale::Fractional(scale)));
        output.change_current_state(state.0, state.1, state.2, Some(at.into()));
        output.set_preferred(mode);
        let global = output.create_global::<State>(&self.display_handle);
        let mut screen =
            Screen { id: OutputId(0), output, global, lock_surface: None, shows_lock: false };
        screen.id = self.model.add_output(name, screen.rect());
        tracing::info!(name, "output connected");
        self.screens.push(screen);
    }

    /// Changes an output's mode, scale, rotation or position.
    pub fn configure_output(
        &mut self,
        id: OutputId,
        mode: Mode,
        scale: f64,
        transform: Transform,
        at: (i32, i32),
    ) {
        let Some(screen) = self.screens.iter().find(|s| s.id == id) else {
            return;
        };
        let scale = Some(Scale::Fractional(scale));
        screen.output.change_current_state(Some(mode), Some(transform), scale, Some(at.into()));
        screen.output.set_preferred(mode);
        screen.configure_lock_surface();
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
        self.backdrops.retain(|id, _| self.screens.iter().any(|s| s.id == *id));
        self.wallpapers.retain(|id, _| self.screens.iter().any(|s| s.id == *id));
        self.sync();
        // The pointer must not be left where a screen used to be.
        let at = self.seat.get_pointer().map(|p| p.current_location());
        if at.is_some_and(|at| self.screen_at(at).is_none()) {
            self.center_pointer();
        }
    }

    /// Puts the pointer in the middle of the focused screen.
    pub fn center_pointer(&mut self) {
        let center = self.screens_by_focus().next().map(|s| s.rect().center());
        if let (Some((x, y)), Some(pointer)) = (center, self.seat.get_pointer()) {
            pointer.set_location((x as f64, y as f64).into());
            self.refresh_pointer_focus();
            self.queue_redraw();
        }
    }

    /// The scale a window is drawn at.
    pub fn window_scale(&self, mapped: &MappedWindow) -> f64 {
        let screen = self.screen(mapped.output).or(self.screens.first());
        screen.map_or(1.0, |s| s.output.current_scale().fractional_scale())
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
    pub fn stack_on(
        &self,
        screen: &Screen,
    ) -> impl DoubleEndedIterator<Item = (WindowId, &MappedWindow)> {
        let (id, area) = (screen.id, screen.rect());
        let all: &[WindowId] = if self.lock.is_active() { &[] } else { &self.stack };
        // With a single screen there are no others to reach over from.
        let alone = self.screens.len() < 2 || self.fullscreen_on(id);
        let others = if alone { &[] } else { all };
        let find = |id: &WindowId| Some((*id, self.windows.get(id)?));
        let own = all.iter().filter_map(find).filter(move |(_, m)| m.output == id);
        own.chain(others.iter().filter_map(find).filter(move |(_, m)| {
            m.output != id && m.kind == WindowKind::Floating && overlap(m.rect, area).is_some()
        }))
    }

    /// Whether a fullscreen window covers the bar and wallpaper.
    pub fn fullscreen_on(&self, id: OutputId) -> bool {
        self.stack
            .iter()
            .filter_map(|w| self.windows.get(w))
            .any(|m| m.output == id && m.kind == WindowKind::Fullscreen)
    }

    /// Answers the frame callbacks of everything visible on an output.
    pub fn send_frames(&self, id: OutputId) {
        let now = Duration::from(self.clock.now());
        let pace = Some(Duration::ZERO);
        let Some(screen) = self.screen(id) else {
            return;
        };
        let output = &screen.output;
        let answer = |surface: &WlSurface| {
            send_frames_surface_tree(surface, output, now, pace, |_, _| Some(output.clone()));
        };
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            answer(surface);
        }
        if let Some(icon) = &self.dnd_icon {
            answer(icon);
        }
        if self.lock.is_active() {
            if let Some(surface) = screen.live_lock_surface() {
                answer(surface);
            }
            return;
        }
        {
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
