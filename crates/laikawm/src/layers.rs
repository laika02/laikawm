//! wlr-layer-shell: bars, wallpaper, launchers, notifications.

use smithay::{
    desktop::{
        LayerSurface, PopupKind, WindowSurfaceType, get_popup_toplevel_coords, layer_map_for_output,
    },
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{Logical, Point, Rectangle},
    wayland::{
        compositor::with_states,
        shell::{
            wlr_layer::{
                KeyboardInteractivity, Layer, LayerSurface as WlrLayerSurface, LayerSurfaceData,
                WlrLayerShellHandler, WlrLayerShellState,
            },
            xdg::PopupSurface,
        },
    },
};
use wm_core::{OutputId, Rect};

use crate::state::{State, toplevel_surface};

/// Layers above the windows, topmost first.
pub const ABOVE: [Layer; 2] = [Layer::Overlay, Layer::Top];
/// Layers below the windows, topmost first.
pub const BELOW: [Layer; 2] = [Layer::Bottom, Layer::Background];

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: WlrLayerSurface,
        output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let layer = LayerSurface::new(surface, namespace);
        let wanted = output.as_ref().and_then(Output::from_resource);
        let screen = match wanted {
            Some(output) => self.screens.iter().find(|s| s.output == output),
            None => self.screens_by_focus().next(),
        };
        let Some(screen) = screen else {
            layer.layer_surface().send_close();
            return;
        };
        if let Err(e) = layer_map_for_output(&screen.output).map_layer(&layer) {
            tracing::warn!("layer surface: {e}");
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        // Only now does the popup have a parent to be positioned against.
        self.constrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        for screen in &self.screens {
            let mut map = layer_map_for_output(&screen.output);
            let layer = map.layers().find(|l| l.layer_surface() == &surface).cloned();
            if let Some(layer) = layer {
                map.unmap_layer(&layer);
            }
        }
        if self.focused_layer.as_ref().is_some_and(|l| l.layer_surface() == &surface) {
            self.focused_layer = None;
        }
        self.layers_changed();
    }
}

impl State {
    /// The layer surface with this root surface, and its output.
    pub fn layer_for(&self, surface: &WlSurface) -> Option<(LayerSurface, Output)> {
        self.screens.iter().find_map(|screen| {
            let map = layer_map_for_output(&screen.output);
            let layer = map.layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)?;
            Some((layer.clone(), screen.output.clone()))
        })
    }

    /// Handles a commit on a layer surface's root.
    pub fn layer_committed(&mut self, layer: &LayerSurface, output: &Output) {
        if self.backend.is_native()
            && layer.layer() == Layer::Background
            && let Some(profiler) = &mut self.profiler
        {
            profiler.background_ready(&output.name(), self.clock.now().into());
        }
        // Arrange first: the initial configure must carry the computed size.
        layer_map_for_output(output).arrange();
        let configured = with_states(layer.wl_surface(), |states| {
            states
                .data_map
                .get::<LayerSurfaceData>()
                .and_then(|data| Some(data.lock().ok()?.initial_configure_sent))
                .unwrap_or(false)
        });
        if !configured {
            layer.layer_surface().send_configure();
        }
        self.layers_changed();
    }

    /// Passes on what a change among layers may affect: the space left for
    /// tiles, and who has the keyboard.
    pub fn layers_changed(&mut self) {
        let mut changed = false;
        for screen in &self.screens {
            let zone = layer_map_for_output(&screen.output).non_exclusive_zone();
            let at = screen.output.current_location() + zone.loc;
            let usable = Rect::new(at.x, at.y, zone.size.w.max(1), zone.size.h.max(1));
            changed |= self.model.set_usable(screen.id, usable);
        }
        if changed || self.keyboard_target() != self.keyboard_focus() {
            self.sync();
        }
        self.queue_redraw();
    }

    /// Who should have the keyboard: a layer demanding it exclusively, then
    /// one the user clicked, then the focused window.
    pub fn keyboard_target(&self) -> Option<WlSurface> {
        if self.lock.is_active() {
            return self.lock_keyboard_target();
        }
        let exclusive = self.screens_by_focus().find_map(|screen| {
            let map = layer_map_for_output(&screen.output);
            ABOVE.into_iter().find_map(|layer| {
                map.layers_on(layer).rev().filter(|l| l.geometry().size.w > 0).find_map(|l| {
                    let wish = l.cached_state().keyboard_interactivity;
                    (wish == KeyboardInteractivity::Exclusive).then(|| l.wl_surface().clone())
                })
            })
        });
        let clicked = || {
            let layer = self.focused_layer.as_ref().filter(|l| l.can_receive_keyboard_focus())?;
            Some(layer.wl_surface().clone())
        };
        let window = || toplevel_surface(self.windows.get(&self.model.focused()?)?);
        exclusive.or_else(clicked).or_else(window)
    }

    /// The layer surface under a point, topmost first: among those above the
    /// windows, or else those below.
    pub fn layer_under(
        &self,
        above: bool,
        pos: Point<f64, Logical>,
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        let screen = self.screen_at(pos)?;
        let shown = self.shown_layers(screen.id);
        let layers = if above { shown.0 } else { shown.1 };
        let corner = screen.output.current_location();
        let map = layer_map_for_output(&screen.output);
        layers.iter().flat_map(|l| map.layers_on(*l).rev()).find_map(|layer| {
            let origin = corner + map.layer_geometry(layer)?.loc;
            let (surface, offset) =
                layer.surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL)?;
            Some((layer.clone(), surface, (offset + origin).to_f64()))
        })
    }

    /// The layers shown above and below the windows on an output.
    pub fn shown_layers(&self, output: OutputId) -> (&'static [Layer], &'static [Layer]) {
        if self.lock.is_active() {
            return (&[], &[]);
        }
        if self.fullscreen_on(output) { (&ABOVE[..1], &[]) } else { (&ABOVE, &BELOW) }
    }

    /// Keeps a popup on screen, wherever its parent is.
    pub fn constrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = smithay::desktop::find_popup_root_surface(&kind) else {
            return;
        };
        let window = self.window_id(&root).and_then(|i| self.windows.get(&i));
        let (origin, screen) = if let Some(mapped) = window {
            let content = mapped.content();
            (Point::from((content.x, content.y)), self.screen(mapped.output))
        } else if let Some((layer, output)) = self.layer_for(&root) {
            let at = layer_map_for_output(&output).layer_geometry(&layer).unwrap_or_default().loc;
            let screen = self.screens.iter().find(|s| s.output == output);
            (output.current_location() + at, screen)
        } else {
            return;
        };
        let Some(r) = screen.map(|s| s.rect()) else {
            return;
        };
        // Positioners work relative to the parent's window geometry.
        let mut target = Rectangle::new((r.x, r.y).into(), (r.w, r.h).into());
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= origin;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
