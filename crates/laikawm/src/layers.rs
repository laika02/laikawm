//! wlr-layer-shell: bars, wallpaper, launchers, notifications.

use smithay::{
    desktop::{
        LayerSurface, PopupKind, WindowSurfaceType, get_popup_toplevel_coords, layer_map_for_output,
    },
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
use wm_core::{Rect, WindowKind};

use crate::state::State;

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
        _output: Option<WlOutput>,
        _layer: Layer,
        namespace: String,
    ) {
        let layer = LayerSurface::new(surface, namespace);
        if let Err(e) = layer_map_for_output(&self.output).map_layer(&layer) {
            tracing::warn!("layer surface: {e}");
        }
    }

    fn new_popup(&mut self, _parent: WlrLayerSurface, popup: PopupSurface) {
        // Only now does the popup have a parent to be positioned against.
        self.constrain_popup(&popup);
    }

    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        let mut map = layer_map_for_output(&self.output);
        let layer = map.layers().find(|l| l.layer_surface() == &surface).cloned();
        if let Some(layer) = layer {
            map.unmap_layer(&layer);
        }
        drop(map);
        if self.focused_layer.as_ref().is_some_and(|l| l.layer_surface() == &surface) {
            self.focused_layer = None;
        }
        self.layers_changed();
    }
}

impl State {
    pub fn layer_for(&self, surface: &WlSurface) -> Option<LayerSurface> {
        layer_map_for_output(&self.output)
            .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
            .cloned()
    }

    /// Handles a commit on a layer surface's root.
    pub fn layer_committed(&mut self, layer: &LayerSurface) {
        // Arrange first: the initial configure must carry the computed size.
        layer_map_for_output(&self.output).arrange();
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
        let zone = layer_map_for_output(&self.output).non_exclusive_zone();
        let usable = Rect::new(zone.loc.x, zone.loc.y, zone.size.w.max(1), zone.size.h.max(1));
        if self.model.set_usable(usable) || self.keyboard_target() != self.keyboard_focus() {
            self.sync();
        }
        self.queue_redraw();
    }

    /// Who should have the keyboard: a layer demanding it exclusively, then
    /// one the user clicked, then the focused window.
    pub fn keyboard_target(&self) -> Option<WlSurface> {
        let map = layer_map_for_output(&self.output);
        let mapped = |l: &&LayerSurface| l.geometry().size.w > 0;
        let exclusive = ABOVE.into_iter().find_map(|layer| {
            map.layers_on(layer).rev().filter(mapped).find(|l| {
                l.cached_state().keyboard_interactivity == KeyboardInteractivity::Exclusive
            })
        });
        exclusive
            .or(self.focused_layer.as_ref().filter(|l| l.can_receive_keyboard_focus()))
            .map(|l| l.wl_surface().clone())
            .or_else(|| {
                let window = self.windows.get(&self.model.focused()?)?;
                window.window.toplevel().map(|t| t.wl_surface().clone())
            })
    }

    /// Whether a fullscreen window covers the bar and wallpaper.
    pub fn fullscreen_active(&self) -> bool {
        let bottom = self.stack.first().and_then(|id| self.windows.get(id));
        bottom.is_some_and(|m| m.kind == WindowKind::Fullscreen)
    }

    /// The layer surface under a point among `layers`, topmost first.
    pub fn layer_under(
        &self,
        layers: &[Layer],
        pos: Point<f64, Logical>,
    ) -> Option<(LayerSurface, WlSurface, Point<f64, Logical>)> {
        let map = layer_map_for_output(&self.output);
        layers.iter().flat_map(|l| map.layers_on(*l).rev()).find_map(|layer| {
            let origin = map.layer_geometry(layer)?.loc;
            let (surface, offset) =
                layer.surface_under(pos - origin.to_f64(), WindowSurfaceType::ALL)?;
            Some((layer.clone(), surface, (offset + origin).to_f64()))
        })
    }

    /// The layers currently shown above and below the windows.
    pub fn shown_layers(&self) -> (&'static [Layer], &'static [Layer]) {
        if self.fullscreen_active() { (&ABOVE[..1], &[]) } else { (&ABOVE, &BELOW) }
    }

    /// Keeps a popup on screen, wherever its parent is.
    pub fn constrain_popup(&self, popup: &PopupSurface) {
        let kind = PopupKind::Xdg(popup.clone());
        let Ok(root) = smithay::desktop::find_popup_root_surface(&kind) else {
            return;
        };
        let origin = if let Some(mapped) = self.window_id(&root).and_then(|i| self.windows.get(&i))
        {
            let content = mapped.content();
            Point::from((content.x, content.y))
        } else if let Some(layer) = self.layer_for(&root) {
            let map = layer_map_for_output(&self.output);
            map.layer_geometry(&layer).unwrap_or_default().loc
        } else {
            return;
        };
        let Some(mode) = self.output.current_mode() else {
            return;
        };
        let scale = self.output.current_scale().fractional_scale();
        // Positioners work relative to the parent's window geometry.
        let mut target = Rectangle::from_size(mode.size.to_f64().to_logical(scale).to_i32_floor());
        target.loc -= get_popup_toplevel_coords(&kind);
        target.loc -= origin;
        popup.with_pending_state(|state| {
            state.geometry = state.positioner.get_unconstrained_geometry(target);
        });
    }
}
