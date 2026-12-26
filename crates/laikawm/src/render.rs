//! What an output shows, as a list of render elements.

use smithay::{
    backend::renderer::{
        Color32F,
        element::{
            AsRenderElements, Id, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::{SolidColorBuffer, SolidColorRenderElement},
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
            utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
        },
        gles::{GlesRenderer, element::PixelShaderElement},
    },
    desktop::{PopupManager, layer_map_for_output},
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::shell::wlr_layer::Layer,
};
use wm_config::Color;
use wm_core::{Rect, WindowId, WindowKind};

use crate::{
    animation::{Drawn, Piece},
    blur::{Backdrop, Live},
    effects::{Content, FILL, Picture, Styled, texture_size},
    profiler::Colors,
    state::{State, content_in, tab_rects_in, toplevel_surface},
};

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;
/// An element cut to its output and moved to that output's framebuffer place.
pub type OutputElement = RelocateRenderElement<CropRenderElement<Element>>;

render_elements! {
    pub Element<=GlesRenderer>;
    Popup = Surface,
    Window = Content,
    Picture = Picture,
    Blurred = Live,
    Solid = SolidColorRenderElement,
    Styled = Styled,
    Shape = PixelShaderElement,
    Pointer = MemoryRenderBufferRenderElement<GlesRenderer>,
}

/// Whether nothing below shows through these surfaces anywhere in `area`.
fn cover(elements: &[Surface], area: Rectangle<i32, Physical>, scale: Scale<f64>) -> bool {
    use smithay::backend::renderer::element::Element as _;
    let mut open = vec![area];
    for e in elements {
        let at = e.geometry(scale).loc;
        let opaque = e.opaque_regions(scale);
        let opaque = opaque.iter().map(|r| Rectangle::new(r.loc + at, r.size));
        open = Rectangle::subtract_rects_many(open, opaque);
    }
    open.is_empty()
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

/// A color made more transparent.
fn faded(color: Color, fade: f32) -> Color {
    let [r, g, b, a] = color;
    [r, g, b, a * fade]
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
        let finish = |elements: Vec<Element>, offset: Point<i32, Physical>| {
            let screen = Rectangle::from_size(pixels);
            elements
                .into_iter()
                .filter_map(|e| CropRenderElement::from_element(e, scale, screen))
                .map(|e| RelocateRenderElement::from_element(e, offset, Relocate::Relative))
                .collect::<Vec<_>>()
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
            return finish(elements, offset);
        }
        let (above, below) = self.shown_layers(screen.id);
        let mut stack: Vec<_> = self.stack_on(screen).map(|(id, _)| id).collect();
        let slide = self.slide.as_ref().filter(|s| s.output == screen.id);
        stack.extend(slide.iter().flat_map(|s| &s.guests));
        let next_focus = slide.and_then(|s| s.focus);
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
        let blur = Some(style.blur).filter(|b| b.enabled).zip(shaders);
        let version = self.blur_version;
        let probe = self.profiler.as_ref().and_then(|p| p.probe());
        let live = |id: Id, rect: Rectangle<i32, Physical>, radius: f32, alpha: f32| {
            let (blur, shaders) = blur?;
            let (shaders, commit) = (shaders.clone(), version);
            let probe = probe.clone();
            Some(Element::from(Live { id, commit, shaders, blur, rect, radius, alpha, probe }))
        };
        let draw_layers = |renderer: &mut GlesRenderer, layers: &[Layer], blurs: bool| {
            let mut out: Vec<Element> = Vec::new();
            for layer in layers.iter().flat_map(|l| map.layers_on(*l).rev()) {
                let Some(geometry) = map.layer_geometry(layer) else { continue };
                let at = geometry.loc.to_physical_precise_round(scale);
                out.extend(layer.render_elements::<Element>(renderer, at, scale, 1.0));
                let look = style.layer_look(layer.namespace());
                if blurs && look.blur {
                    let id = Id::from_wayland_resource(layer.wl_surface()).namespaced(1);
                    let size = geometry.size.to_physical_precise_round(scale);
                    let radius = (look.corner_radius as f64 * scale.x) as f32;
                    out.extend(live(id, Rectangle::new(at, size), radius, 1.0));
                }
            }
            out
        };
        let mut overlay = draw_layers(renderer, above, true);
        let mut underlay = draw_layers(renderer, below, true);
        let backdrop = self.backdrops.entry(screen.id).or_default();
        if blur.is_none() {
            *backdrop = None;
        }
        let mut checked = false;
        // What shows through a window. Tiled ones have only the wallpaper
        // below them, and that needs to be blurred only once, and not at all
        // before the first window asks for it.
        let mut behind = |renderer: &mut GlesRenderer,
                          id: &Id,
                          kind,
                          clip: Rectangle<i32, Physical>,
                          radius,
                          alpha| {
            if kind == WindowKind::Floating && !style.blur.xray {
                return live(id.namespaced(1), clip, radius, alpha);
            }
            let (blur, shaders) = blur?;
            if !std::mem::replace(&mut checked, true) {
                let sharp = finish(draw_layers(renderer, below, false), Point::default());
                let background = style.background.into();
                let made = Backdrop::update(
                    backdrop, renderer, shaders, &sharp, pixels, scale.x, blur, background,
                );
                if let Err(e) = made {
                    tracing::warn!("blur: {e:#}");
                    *backdrop = None;
                }
            }
            let backdrop = backdrop.as_ref()?;
            Some(Element::from(Picture {
                id: id.clone(),
                commit: backdrop.commit,
                program: shaders.clone(),
                texture: backdrop.texture().clone(),
                src: Rectangle::new(
                    (clip.loc.x as f64, clip.loc.y as f64).into(),
                    (clip.size.w as f64, clip.size.h as f64).into(),
                ),
                dst: clip,
                transform: Transform::Normal,
                window: clip,
                radius,
                alpha,
                // Whatever the wallpaper is like, the blur shader fills it.
                solid: true,
            }))
        };
        let now = std::time::Instant::now();
        let keep_pieces = style.animations.enabled && shaders.is_some();

        let mut popups: Vec<Element> = Vec::new();
        let mut tiles: Vec<Element> = Vec::new();
        for id in stack.iter().rev() {
            let Some(mapped) = self.windows.get_mut(id) else {
                continue;
            };
            let Some(surface) = toplevel_surface(mapped) else {
                continue;
            };
            let (rect, fade) = mapped.visual(now);
            let c = content_in(rect, mapped.border_width, mapped.tab_bar);
            let geometry = mapped.window.geometry();
            let origin = Point::from((c.x, c.y)) - geometry.loc;

            for (popup, offset) in PopupManager::popups_for_surface(&surface) {
                let at = origin + geometry.loc + offset - popup.geometry().loc;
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
            let clip: Rectangle<i32, Physical> =
                Rectangle::<i32, Logical>::new(Point::from((c.x, c.y)) - corner, (c.w, c.h).into())
                    .to_physical_precise_round(scale);
            let opacity = mapped.look.opacity * fade;
            let contents = mapped.contents((c.w, c.h).into(), scale);
            let elements: Vec<Surface> = render_elements_from_surface_tree(
                renderer,
                &surface,
                physical(origin),
                scale,
                opacity,
                Kind::Unspecified,
            );
            let solid_now = contents.rest.is_empty()
                && contents.stretch == Scale::from(1.0)
                && cover(&elements, clip, scale);
            let pivot = clip.loc;
            // Under a tab strip or fullscreen, corners stay square.
            let fullscreen = mapped.kind == WindowKind::Fullscreen;
            let radius = if fullscreen || shaders.is_none() { 0 } else { style.corner_radius };
            let inner_radius = if mapped.tab_bar > 0 { 0 } else { radius };
            let active = focused == Some(*id) || next_focus == Some(*id);
            let px = |length: i32| (length as f64 * scale.x) as f32;
            if let Some(shaders) = shaders
                && style.dim_inactive > 0.0
                && mapped.look.dim
                && !active
                && !fullscreen
            {
                let black = [0.0, 0.0, 0.0, style.dim_inactive as f32 * fade];
                let r = px(inner_radius);
                let shade = &mut mapped.shade;
                tiles.push(shade.draw(shaders, c, corner, black, r, FILL, 0, scale.x).into());
            }
            let border = if active {
                style.border_focused
            } else if self.urgent.contains(id) {
                style.border_urgent
            } else {
                style.border_unfocused
            };
            if keep_pieces {
                let dims = style.dim_inactive > 0.0 && mapped.look.dim && !active && !fullscreen;
                mapped.drawn = Drawn {
                    pieces: elements.iter().filter_map(|e| Piece::new(e, pivot, scale)).collect(),
                    client: geometry.size,
                    border,
                    dim: if dims { style.dim_inactive as f32 } else { 0.0 },
                    solid: solid_now,
                };
            }
            if let Some(shaders) = shaders {
                let (one, radius) = (Scale::from(1.0), px(inner_radius));
                let rest = |p: &Piece| p.picture(shaders, clip, one, radius, opacity).into();
                tiles.extend(contents.rest.iter().map(rest));
            }
            tiles.extend(elements.into_iter().filter_map(|e| {
                let texture = texture_size(&e);
                let e = RescaleRenderElement::from_element(e, pivot, contents.stretch);
                let styled = Styled::new(e, texture, shaders, clip, scale, px(inner_radius))?;
                Some(styled.map_or_else(Element::from, Element::from))
            }));
            if mapped.look.blur && !fullscreen && !solid_now {
                let radius = px(inner_radius);
                tiles.extend(behind(renderer, &mapped.backdrop, mapped.kind, clip, radius, fade));
            }

            if mapped.tab_bar > 0 {
                let rects = tab_rects_in(rect, mapped.border_width, mapped.tab_bar, &mapped.tabs);
                mapped.tab_buffers.resize_with(rects.len(), Default::default);
                for (buffer, (tab, r)) in mapped.tab_buffers.iter_mut().zip(rects) {
                    let color = if tab == *id { style.tab_active } else { style.tab_inactive };
                    buffer.update(Size::from((r.w, r.h)), color);
                    tiles.push(solid(buffer, r, fade));
                }
            }

            let color = faded(border, fade);
            let width = mapped.border_width;
            let outer_radius = if radius > 0 { radius + width } else { 0 };
            let shadow = &style.shadow;
            let mut cast = None;
            if let Some(shaders) = shaders
                && shadow.radius > 0
                && !fullscreen
            {
                let color = faded(if active { shadow.focused } else { shadow.unfocused }, fade);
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
            let strips = border_strips(rect, width);
            for (buffer, strip) in mapped.border.iter_mut().zip(strips) {
                buffer.update(Size::from((strip.w, strip.h)), color);
                tiles.push(solid(buffer, strip, 1.0));
            }
            tiles.extend(cast.map(Element::from));
        }
        let mut leaving: Vec<Element> = Vec::new();
        let shown = self.ghosts.iter_mut().filter(|g| g.output == screen.id);
        for (ghost, shaders) in shown.rev().filter_map(|g| Some((g, shaders?))) {
            let (rect, fade) = ghost.visual(now);
            let width = ghost.border_width;
            let c = content_in(rect, width, ghost.tab_bar);
            let clip: Rectangle<i32, Physical> =
                Rectangle::<i32, Logical>::new(Point::from((c.x, c.y)) - corner, (c.w, c.h).into())
                    .to_physical_precise_round(scale);
            let px = |length: i32| (length as f64 * scale.x) as f32;
            let fullscreen = ghost.kind == WindowKind::Fullscreen;
            let radius = if fullscreen { 0 } else { style.corner_radius };
            let outer = if radius > 0 { px(radius + width) } else { 0.0 };
            let radius = if ghost.tab_bar > 0 { 0.0 } else { px(radius) };
            if ghost.drawn.dim > 0.0 {
                let black = [0.0, 0.0, 0.0, ghost.drawn.dim * fade];
                let shade = &mut ghost.shade;
                leaving
                    .push(shade.draw(shaders, c, corner, black, radius, FILL, 0, scale.x).into());
            }
            let client = ghost.drawn.client;
            let stretch = Scale::from((
                c.w as f64 / client.w.max(1) as f64,
                c.h as f64 / client.h.max(1) as f64,
            ));
            let alpha = ghost.opacity * fade;
            let picture = |p: &Piece| p.picture(shaders, clip, stretch, radius, alpha).into();
            leaving.extend(ghost.drawn.pieces.iter().map(picture));
            let solid = ghost.drawn.solid && fade >= 1.0 && stretch == Scale::from(1.0);
            if ghost.blur && !fullscreen && !solid {
                leaving.extend(behind(renderer, &ghost.backdrop, ghost.kind, clip, radius, fade));
            }
            if width > 0 {
                let color = faded(ghost.drawn.border, fade);
                let (ring, w) = (&mut ghost.ring, px(width));
                leaving.push(ring.draw(shaders, rect, corner, color, outer, w, 0, scale.x).into());
            }
            if style.shadow.radius > 0 && !fullscreen {
                let (color, reach) = (faded(style.shadow.unfocused, fade), style.shadow.radius);
                let cast = &mut ghost.shadow;
                leaving.push(
                    cast.draw(shaders, rect, corner, color, outer, 0.0, reach, scale.x).into(),
                );
            }
        }
        if let Some(r) = self.drop_preview {
            self.preview_buffer.update(Size::from((r.w, r.h)), style.border_focused);
            popups.push(solid(&self.preview_buffer, r, 0.35));
        }
        let mut all = cursor;
        if let Some(prompt) = &mut self.prompt {
            all.extend(prompt.element(renderer, pixels, scale.x).map(Element::from));
        }
        if let Some(profiler) = &mut self.profiler {
            let name = screen.output.name();
            let colors = Colors::new(style);
            let panel = profiler.panel(renderer, &name, pixels, scale.x, colors);
            all.extend(panel.map(Element::from));
        }
        // Launchers and menus of bars go above everything windows show.
        all.append(&mut popups);
        all.append(&mut overlay);
        all.append(&mut leaving);
        all.append(&mut tiles);
        all.append(&mut underlay);
        finish(all, offset)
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
