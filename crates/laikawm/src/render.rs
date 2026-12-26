//! What an output shows, as a list of render elements.

use smithay::{
    backend::renderer::{
        Color32F,
        element::{
            AsRenderElements, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{CropRenderElement, Relocate, RelocateRenderElement},
        },
        gles::{GlesRenderer, element::PixelShaderElement},
    },
    desktop::{PopupManager, layer_map_for_output},
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::shell::wlr_layer::Layer,
};
use wm_core::{Rect, WindowId, WindowKind};

use crate::{
    effects::{FILL, Styled},
    state::{State, toplevel_surface},
};

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;
/// An element cut to its output and moved to that output's framebuffer place.
pub type OutputElement = RelocateRenderElement<CropRenderElement<Element>>;

render_elements! {
    pub Element<=GlesRenderer>;
    Popup = Surface,
    Window = CropRenderElement<Surface>,
    Solid = SolidColorRenderElement,
    Styled = Styled,
    Shape = PixelShaderElement,
    Pointer = MemoryRenderBufferRenderElement<GlesRenderer>,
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
        with_cursor: bool,
    ) -> Vec<OutputElement> {
        let screen = &self.screens[index];
        let scale = Scale::from(screen.output.current_scale().fractional_scale());
        let corner = screen.output.current_location();
        let pixels = screen.pixels();
        let cursor = if with_cursor && (self.draws_cursor() || self.dnd_icon.is_some()) {
            self.cursor_elements(corner, scale)
        } else {
            Vec::new()
        };
        let finish = |elements: Vec<Element>| {
            let screen = Rectangle::from_size(pixels);
            elements
                .into_iter()
                .filter_map(|e| CropRenderElement::from_element(e, scale, screen))
                .map(|e| RelocateRenderElement::from_element(e, offset, Relocate::Relative))
                .collect()
        };
        let screen = &self.screens[index];
        if self.lock.is_active() {
            let mut elements = cursor;
            if let Some(surface) = screen.live_lock_surface() {
                elements.extend(render_elements_from_surface_tree::<_, Element>(
                    self.backend.renderer(),
                    surface,
                    (0, 0),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }
            return finish(elements);
        }
        let (above, below) = self.shown_layers(screen.id);
        let stack = self.stack_on(screen);
        let focused = self.model.focused();
        let style = &self.settings.current;
        let map = layer_map_for_output(&screen.output);
        let renderer = self.backend.renderer();
        let shaders = self.shaders.as_ref();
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
                mapped.look.opacity,
                Kind::Unspecified,
            );
            // Under a tab strip or fullscreen, corners stay square.
            let fullscreen = mapped.kind == WindowKind::Fullscreen;
            let radius = if fullscreen || shaders.is_none() { 0 } else { style.corner_radius };
            let inner_radius = if mapped.tab_bar > 0 { 0 } else { radius };
            let active = focused == Some(*id);
            let px = |length: i32| (length as f64 * scale.x) as f32;
            if let Some(shaders) = shaders
                && style.dim_inactive > 0.0
                && mapped.look.dim
                && !active
                && !fullscreen
            {
                let black = [0.0, 0.0, 0.0, style.dim_inactive as f32];
                let r = px(inner_radius);
                let shade = &mut mapped.shade;
                tiles.push(shade.draw(shaders, c, corner, black, r, FILL, 0, scale.x).into());
            }
            tiles.extend(elements.into_iter().filter_map(|e| {
                let styled = Styled::new(e, shaders, clip, scale, px(inner_radius))?;
                Some(styled.map_or_else(Element::from, Element::from))
            }));

            if mapped.tab_bar > 0 {
                let rects: Vec<_> = mapped.tab_rects().collect();
                mapped.tab_buffers.resize_with(rects.len(), Default::default);
                for (buffer, (tab, r)) in mapped.tab_buffers.iter_mut().zip(rects) {
                    let color = if tab == *id { style.tab_active } else { style.tab_inactive };
                    buffer.update(Size::from((r.w, r.h)), color);
                    tiles.push(solid(buffer, r, 1.0));
                }
            }

            let color = if active {
                style.border_focused
            } else if self.urgent.contains(id) {
                style.border_urgent
            } else {
                style.border_unfocused
            };
            let (rect, width) = (mapped.rect, mapped.border_width);
            let outer_radius = if radius > 0 { radius + width } else { 0 };
            let shadow = &style.shadow;
            let mut cast = None;
            if let Some(shaders) = shaders
                && shadow.radius > 0
                && !fullscreen
            {
                let color = if active { shadow.focused } else { shadow.unfocused };
                let (r, reach) = (px(outer_radius), shadow.radius);
                let shape = &mut mapped.shadow;
                cast = Some(shape.draw(shaders, rect, corner, color, r, 0.0, reach, scale.x));
            }
            if let Some(shaders) = shaders.filter(|_| radius > 0 && width > 0) {
                let (r, w) = (px(outer_radius), px(width));
                let ring = &mut mapped.ring;
                tiles.push(ring.draw(shaders, rect, corner, color, r, w, 0, scale.x).into());
                tiles.extend(cast.map(Element::from));
                continue;
            }
            if width == 0 {
                tiles.extend(cast.map(Element::from));
                continue;
            }
            let strips = border_strips(mapped.rect, mapped.border_width);
            for (buffer, strip) in mapped.border.iter_mut().zip(strips) {
                buffer.update(Size::from((strip.w, strip.h)), color);
                tiles.push(solid(buffer, strip, 1.0));
            }
            tiles.extend(cast.map(Element::from));
        }
        if let Some(r) = self.drop_preview {
            self.preview_buffer.update(Size::from((r.w, r.h)), style.border_focused);
            popups.push(solid(&self.preview_buffer, r, 0.35));
        }
        let mut all = cursor;
        // Launchers and menus of bars go above everything windows show.
        all.append(&mut popups);
        all.append(&mut overlay);
        all.append(&mut tiles);
        all.append(&mut underlay);
        finish(all)
    }

    /// Shown where nothing else is.
    pub fn clear_color(&self) -> Color32F {
        if self.lock.is_active() {
            return Color32F::BLACK;
        }
        self.settings.current.background.into()
    }

    /// A window by itself, without border, for capturing.
    pub fn window_capture_elements(&mut self, id: WindowId) -> Vec<OutputElement> {
        let Some(mapped) = self.windows.get(&id) else {
            return Vec::new();
        };
        let Some(surface) = toplevel_surface(mapped) else {
            return Vec::new();
        };
        let scale = Scale::from(self.window_scale(mapped));
        let c = mapped.content();
        let at = mapped.surface_origin() - Point::from((c.x, c.y));
        let at: Point<i32, Physical> = at.to_physical_precise_round(scale);
        let size: Size<i32, Physical> =
            Size::<i32, Logical>::from((c.w, c.h)).to_physical_precise_round(scale);
        let renderer = self.backend.renderer();
        let elements: Vec<Element> = render_elements_from_surface_tree(
            renderer,
            &surface,
            at,
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements
            .into_iter()
            .filter_map(|e| CropRenderElement::from_element(e, scale, Rectangle::from_size(size)))
            .map(|e| RelocateRenderElement::from_element(e, (0, 0), Relocate::Relative))
            .collect()
    }
}
