use anyhow::{Result, anyhow};
use smithay::{
    backend::renderer::{
        Frame, Renderer,
        element::{
            AsRenderElements, Kind,
            solid::SolidColorRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::CropRenderElement,
        },
        gles::GlesRenderer,
    },
    desktop::{PopupManager, layer_map_for_output},
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::shell::wlr_layer::Layer,
};
use wm_core::Rect;

use crate::state::{BORDER, State, toplevel_surface};

const BACKGROUND: [f32; 4] = [0.08, 0.09, 0.11, 1.0];
const FOCUSED: [f32; 4] = [0.537, 0.667, 0.733, 1.0];
const UNFOCUSED: [f32; 4] = [0.208, 0.235, 0.275, 1.0];

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;

render_elements! {
    Element<=GlesRenderer>;
    Popup = Surface,
    Window = CropRenderElement<Surface>,
    Border = SolidColorRenderElement,
}

/// Top, bottom, left and right strips just inside `tile`.
fn border_strips(tile: Rect) -> [Rect; 4] {
    let Rect { x, y, w, h } = tile;
    let b = BORDER;
    let side = (h - 2 * b).max(0);
    [
        Rect::new(x, y, w, b),
        Rect::new(x, y + h - b, w, b),
        Rect::new(x, y + b, b, side),
        Rect::new(x + w - b, y + b, b, side),
    ]
}

impl State {
    /// Draws one frame. Returns false if nothing had changed on screen.
    pub fn render(&mut self) -> Result<bool> {
        let scale = Scale::from(self.output.current_scale().fractional_scale());
        let focused = self.model.focused();
        let (above, below) = self.shown_layers();
        let map = layer_map_for_output(&self.output);
        let renderer = self.backend.renderer();
        let mut draw_layers = |layers: &[Layer], out: &mut Vec<Element>| {
            for layer in layers.iter().flat_map(|l| map.layers_on(*l).rev()) {
                let Some(geometry) = map.layer_geometry(layer) else { continue };
                let at = geometry.loc.to_physical_precise_round(scale);
                out.extend(layer.render_elements::<Element>(renderer, at, scale, 1.0));
            }
        };
        let (mut overlay, mut underlay) = (Vec::new(), Vec::new());
        draw_layers(above, &mut overlay);
        draw_layers(below, &mut underlay);

        // Front to back.
        let mut popups: Vec<Element> = Vec::new();
        let mut tiles: Vec<Element> = Vec::new();
        for id in self.stack.iter().rev() {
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
                    at.to_physical_precise_round::<_, i32>(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }

            // Clients may be larger than their tile, briefly or for good;
            // never let them paint over a neighbour.
            let c = mapped.content();
            let clip: Rectangle<i32, Physical> =
                Rectangle::<i32, Logical>::new((c.x, c.y).into(), (c.w, c.h).into())
                    .to_physical_precise_round(scale);
            let elements: Vec<Surface> = render_elements_from_surface_tree(
                renderer,
                &surface,
                origin.to_physical_precise_round::<_, i32>(scale),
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

            if mapped.border_width() == 0 {
                continue;
            }
            let color = if focused == Some(*id) { FOCUSED } else { UNFOCUSED };
            for (buffer, strip) in mapped.border.iter_mut().zip(border_strips(mapped.rect)) {
                buffer.update(Size::from((strip.w, strip.h)), color);
                let at: Point<i32, Logical> = (strip.x, strip.y).into();
                tiles.push(Element::from(SolidColorRenderElement::from_buffer(
                    buffer,
                    at.to_physical_precise_round::<_, i32>(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                )));
            }
        }
        if let Some(r) = self.drop_preview {
            self.preview_buffer.update(Size::from((r.w, r.h)), FOCUSED);
            let at: Point<i32, Logical> = (r.x, r.y).into();
            popups.push(Element::from(SolidColorRenderElement::from_buffer(
                &self.preview_buffer,
                at.to_physical_precise_round::<_, i32>(scale),
                scale,
                0.35,
                Kind::Unspecified,
            )));
        }
        popups.append(&mut overlay);
        popups.append(&mut tiles);
        popups.append(&mut underlay);

        // The buffer age can only be queried while the EGL surface is current,
        // and importing client buffers above made the context current without
        // it. Beginning an empty frame binds the surface again.
        {
            let size = self.backend.window_size();
            let (renderer, mut framebuffer) =
                self.backend.bind().map_err(|e| anyhow!("bind: {e}"))?;
            // Nothing was drawn, so there is nothing to wait for.
            let _sync = renderer
                .render(&mut framebuffer, size, Transform::Normal)
                .and_then(|frame| frame.finish())
                .map_err(|e| anyhow!("begin frame: {e}"))?;
        }
        let age = self.backend.buffer_age().unwrap_or(0);
        let damage = {
            let (renderer, mut framebuffer) =
                self.backend.bind().map_err(|e| anyhow!("bind: {e}"))?;
            self.damage_tracker
                .render_output(renderer, &mut framebuffer, age, &popups, BACKGROUND)
                .map_err(|e| anyhow!("draw: {e}"))?
                .damage
                .cloned()
        };
        let Some(damage) = damage else {
            return Ok(false);
        };
        self.backend.submit(Some(&damage)).map_err(|e| anyhow!("submit: {e}"))?;
        Ok(true)
    }
}
