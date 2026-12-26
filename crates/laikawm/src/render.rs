//! What an output shows, as a list of render elements.

use smithay::{
    backend::renderer::{
        element::{
            AsRenderElements, Kind,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{CropRenderElement, Relocate, RelocateRenderElement},
        },
        gles::GlesRenderer,
    },
    desktop::{PopupManager, layer_map_for_output},
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::shell::wlr_layer::Layer,
};
use wm_core::Rect;

use crate::state::{State, toplevel_surface};

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;
/// An element cut to its output and moved to that output's framebuffer place.
pub type OutputElement = RelocateRenderElement<CropRenderElement<Element>>;

render_elements! {
    pub Element<=GlesRenderer>;
    Popup = Surface,
    Window = CropRenderElement<Surface>,
    Solid = SolidColorRenderElement,
}

/// Top, bottom, left and right strips of width `b` just inside `tile`.
fn border_strips(tile: Rect, b: i32) -> [Rect; 4] {
    let Rect { x, y, w, h } = tile;
    let side = (h - 2 * b).max(0);
    [
        Rect::new(x, y, w, b),
        Rect::new(x, y + h - b, w, b),
        Rect::new(x, y + b, b, side),
        Rect::new(x + w - b, y + b, b, side),
    ]
}

impl State {
    /// Everything visible on a screen, front to back, clipped to it and
    /// shifted by `offset`.
    pub fn output_elements(
        &mut self,
        index: usize,
        offset: Point<i32, Physical>,
    ) -> Vec<OutputElement> {
        let screen = &self.screens[index];
        let scale = Scale::from(screen.output.current_scale().fractional_scale());
        let corner = screen.output.current_location();
        let mode = screen.output.current_mode().map(|m| m.size).unwrap_or_default();
        let (above, below) = self.shown_layers(screen.id);
        let stack = self.stack_on(screen);
        let focused = self.model.focused();
        let style = &self.settings.current;
        let map = layer_map_for_output(&screen.output);
        let renderer = self.backend.window.renderer();
        let physical = |at: Point<i32, Logical>| -> Point<i32, Physical> {
            (at - corner).to_physical_precise_round(scale)
        };
        let solid = |buffer: &SolidColorBuffer, r: Rect, alpha| {
            let at = physical((r.x, r.y).into());
            let kind = Kind::Unspecified;
            Element::from(SolidColorRenderElement::from_buffer(buffer, at, scale, alpha, kind))
        };
        let mut draw_layers = |layers: &[Layer]| {
            let mut out: Vec<Element> = Vec::new();
            for layer in layers.iter().flat_map(|l| map.layers_on(*l).rev()) {
                let Some(geometry) = map.layer_geometry(layer) else { continue };
                let at = geometry.loc.to_physical_precise_round(scale);
                out.extend(layer.render_elements::<Element>(renderer, at, scale, 1.0));
            }
            out
        };
        let mut overlay = draw_layers(above);
        let mut underlay = draw_layers(below);

        let mut popups: Vec<Element> = Vec::new();
        let mut tiles: Vec<Element> = Vec::new();
        for id in stack.iter().rev() {
            let Some(mapped) = self.windows.get_mut(id) else {
                continue;
            };
            let Some(surface) = toplevel_surface(mapped) else {
                continue;
            };
            let origin = mapped.surface_origin();

            for (popup, offset) in PopupManager::popups_for_surface(&surface) {
                let at = origin + mapped.window.geometry().loc + offset - popup.geometry().loc;
                popups.extend(render_elements_from_surface_tree::<_, Element>(
                    renderer,
                    popup.wl_surface(),
                    physical(at),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }

            // Clients may be larger than their tile, briefly or for good;
            // never let them paint over a neighbour.
            let c = mapped.content();
            let clip: Rectangle<i32, Physical> =
                Rectangle::<i32, Logical>::new(Point::from((c.x, c.y)) - corner, (c.w, c.h).into())
                    .to_physical_precise_round(scale);
            let elements: Vec<Surface> = render_elements_from_surface_tree(
                renderer,
                &surface,
                physical(origin),
                scale,
                1.0,
                Kind::Unspecified,
            );
            tiles.extend(
                elements
                    .into_iter()
                    .filter_map(|e| CropRenderElement::from_element(e, scale, clip))
                    .map(Element::from),
            );

            if mapped.tab_bar > 0 {
                let rects: Vec<_> = mapped.tab_rects().collect();
                mapped.tab_buffers.resize_with(rects.len(), Default::default);
                for (buffer, (tab, r)) in mapped.tab_buffers.iter_mut().zip(rects) {
                    let color = if tab == *id { style.tab_active } else { style.tab_inactive };
                    buffer.update(Size::from((r.w, r.h)), color);
                    tiles.push(solid(buffer, r, 1.0));
                }
            }

            if mapped.border_width == 0 {
                continue;
            }
            let color =
                if focused == Some(*id) { style.border_focused } else { style.border_unfocused };
            let strips = border_strips(mapped.rect, mapped.border_width);
            for (buffer, strip) in mapped.border.iter_mut().zip(strips) {
                buffer.update(Size::from((strip.w, strip.h)), color);
                tiles.push(solid(buffer, strip, 1.0));
            }
        }
        if let Some(r) = self.drop_preview {
            self.preview_buffer.update(Size::from((r.w, r.h)), style.border_focused);
            popups.push(solid(&self.preview_buffer, r, 0.35));
        }
        popups.append(&mut overlay);
        popups.append(&mut tiles);
        popups.append(&mut underlay);
        popups
            .into_iter()
            .filter_map(|e| CropRenderElement::from_element(e, scale, Rectangle::from_size(mode)))
            .map(|e| RelocateRenderElement::from_element(e, offset, Relocate::Relative))
            .collect()
    }
}
