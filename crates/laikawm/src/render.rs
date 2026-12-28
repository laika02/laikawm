//! What an output shows, as a list of render elements.

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            BufferType, Color32F, Texture as _, buffer_type,
            element::{
                AsRenderElements, Element as _, Id, Kind,
                memory::MemoryRenderBufferRenderElement,
                solid::{SolidColorBuffer, SolidColorRenderElement},
                surface::{
                    WaylandSurfaceRenderElement, WaylandSurfaceTexture,
                    render_elements_from_surface_tree,
                },
                utils::{CropRenderElement, Relocate, RelocateRenderElement, RescaleRenderElement},
            },
            gles::{GlesRenderer, element::PixelShaderElement},
            utils::with_renderer_surface_state,
        },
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
    blur::{Backdrop, BackdropPicture, DirectWallpaper, Live},
    effects::{Content, FILL, Picture, Styled, texture_size},
    material::Worn,
    profiler::Colors,
    state::{State, content_in, tab_rects_in, toplevel_surface},
    wallpaper::{WallpaperElement, wallpaper_element},
};

type Surface = WaylandSurfaceRenderElement<GlesRenderer>;
/// An element cut to its output and moved to that output's framebuffer place.
pub type OutputElement = RelocateRenderElement<CropRenderElement<Element>>;

render_elements! {
    pub Element<=GlesRenderer>;
    Popup = Surface,
    Window = Content,
    Picture = Picture,
    Backdrop = BackdropPicture,
    Wallpaper = WallpaperElement,
    Blurred = Live,
    Solid = SolidColorRenderElement,
    Styled = Styled,
    Shape = PixelShaderElement,
    Pointer = MemoryRenderBufferRenderElement<GlesRenderer>,
}

/// Whether nothing below shows through these surfaces anywhere in `area`.
fn cover(elements: &[Surface], area: Rectangle<i32, Physical>, scale: Scale<f64>) -> bool {
    use smithay::backend::renderer::element::Element as _;
    if area.is_empty() {
        return true;
    }
    // Fast path: a single opaque region covers the entire clip (99% of opaque
    // windows), avoiding any `Vec` allocation or rectangle subtraction.
    for e in elements {
        let at = e.geometry(scale).loc;
        for r in e.opaque_regions(scale).iter() {
            if Rectangle::new(r.loc + at, r.size).contains_rect(area) {
                return true;
            }
        }
    }
    let mut open = vec![area];
    for e in elements {
        let at = e.geometry(scale).loc;
        let opaque = e.opaque_regions(scale);
        if opaque.is_empty() {
            continue;
        }
        let opaque = opaque.iter().map(|r| Rectangle::new(r.loc + at, r.size));
        open = Rectangle::subtract_rects_many(open, opaque);
        if open.is_empty() {
            return true;
        }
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
        let native = self.backend.is_native();
        let finish = |elements: Vec<Element>, offset: Point<i32, Physical>| {
            let screen = Rectangle::from_size(pixels);
            // Displays cut off the pointer themselves. If we did, it would no
            // longer fit its plane, and be drawn with everything else.
            let area = |e: &Element| {
                let place = e.geometry(scale);
                let whole = native && e.kind() == Kind::Cursor && place.overlaps(screen);
                if whole { place } else { screen }
            };
            elements
                .into_iter()
                .filter_map(|e| {
                    let area = area(&e);
                    CropRenderElement::from_element(e, scale, area)
                })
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
        let screen_id = screen.id;
        let mut stack = std::mem::take(&mut self.render_stack);
        stack.clear();
        stack.extend(self.stack_on(screen).map(|(id, _)| id));
        let slide = self.slide.as_ref().filter(|s| s.output == screen_id);
        // Sticky windows stay where they are, so other workspaces pass below.
        let mut lowest_sticky = stack.iter().position(|id| {
            self.model.is_sticky(*id) && self.windows.get(id).is_some_and(|m| m.output == screen_id)
        });
        let guests = slide.iter().flat_map(|s| &s.guests).copied();
        let at = lowest_sticky.unwrap_or(stack.len());
        let before = stack.len();
        stack.splice(at..at, guests);
        lowest_sticky = lowest_sticky.map(|i| i + stack.len() - before);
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
        let materials = &self.materials;
        let wear = |name: &Option<String>, focused: bool| {
            blur.and_then(|_| materials.wear(name.as_deref(), scale.x, focused))
        };
        let live = |id: &Id,
                    rect: Rectangle<i32, Physical>,
                    radius: f32,
                    alpha: f32,
                    material: Option<Worn>| {
            let (blur, shaders) = blur?;
            let shaders = shaders.clone();
            let commit = material.as_ref().and_then(|m| m.ticks).unwrap_or(version);
            let id = id.namespaced(Worn::namespace(material.as_ref()));
            let probe = probe.clone();
            Some(Element::from(Live {
                id,
                commit,
                shaders,
                blur,
                rect,
                radius,
                alpha,
                material,
                probe,
            }))
        };
        let mut overlay = Vec::new();
        for layer in above.iter().flat_map(|l| map.layers_on(*l).rev()) {
            let Some(geometry) = map.layer_geometry(layer) else {
                continue;
            };
            let at = geometry.loc.to_physical_precise_round(scale);
            overlay.extend(layer.render_elements::<Element>(renderer, at, scale, 1.0));
            let look = style.layer_look(layer.namespace());
            if look.blur {
                let id = Id::from_wayland_resource(layer.wl_surface());
                let size = geometry.size.to_physical_precise_round(scale);
                let radius = (look.corner_radius as f64 * scale.x) as f32;
                let material = wear(&look.material, false);
                overlay.extend(live(&id, Rectangle::new(at, size), radius, 1.0, material));
            }
        }
        let mut underlay = Vec::new();
        let mut single_shm_wallpaper = true;
        let mut below_layer_count = 0usize;
        let bg_layer_count = map.layers_on(Layer::Background).count();
        let mut ring_wallpaper: Option<WallpaperElement> = None;
        for layer in below.iter().flat_map(|l| map.layers_on(*l).rev()) {
            let Some(geometry) = map.layer_geometry(layer) else {
                continue;
            };
            below_layer_count += 1;
            let at = geometry.loc.to_physical_precise_round(scale);
            let used_ring = if bg_layer_count == 1 && layer.layer() == Layer::Background {
                let ring = self.wallpapers.entry(screen_id).or_default();
                if let Some(elem) = wallpaper_element(ring, renderer, layer, geometry, scale) {
                    ring_wallpaper = Some(elem.clone());
                    underlay.push(Element::from(elem));
                    true
                } else {
                    ring.clear();
                    false
                }
            } else {
                false
            };
            if !used_ring {
                if single_shm_wallpaper {
                    let is_shm = with_renderer_surface_state(layer.wl_surface(), |st| {
                        st.buffer().is_some_and(|b| matches!(buffer_type(b), Some(BufferType::Shm)))
                    })
                    .unwrap_or(false);
                    single_shm_wallpaper = below_layer_count == 1 && is_shm;
                }
                underlay.extend(layer.render_elements::<Element>(renderer, at, scale, 1.0));
            }
            let look = style.layer_look(layer.namespace());
            if look.blur {
                let id = Id::from_wayland_resource(layer.wl_surface());
                let size = geometry.size.to_physical_precise_round(scale);
                let radius = (look.corner_radius as f64 * scale.x) as f32;
                let material = wear(&look.material, false);
                underlay.extend(live(&id, Rectangle::new(at, size), radius, 1.0, material));
            }
        }
        if bg_layer_count != 1
            && let Some(ring) = self.wallpapers.get_mut(&screen_id)
        {
            ring.clear();
        }
        single_shm_wallpaper &= below_layer_count == 1;
        let backdrop_slot = self.backdrops.entry(screen_id).or_default();
        if blur.is_none() {
            *backdrop_slot = None;
        }
        // Only update the blurred wallpaper backdrop if at least one visible
        // translucent window or ghost actually needs it on this frame.
        let mut backdrop_updated = false;
        let mut behind = |renderer: &mut GlesRenderer,
                          id: &Id,
                          kind: WindowKind,
                          clip: Rectangle<i32, Physical>,
                          radius: f32,
                          alpha: f32,
                          material: Option<Worn>|
         -> Option<Element> {
            if kind == WindowKind::Floating && !style.blur.xray {
                return live(id, clip, radius, alpha, material);
            }
            let (blur_cfg, shaders) = blur?;
            if !backdrop_updated {
                backdrop_updated = true;
                let (raw_below, direct_tex) = if below_layer_count == 1
                    && let Some(wp) = &ring_wallpaper
                {
                    let direct = (wp.geometry == Rectangle::from_size(pixels)
                        && wp.texture.size().w == pixels.w
                        && wp.texture.size().h == pixels.h)
                        .then(|| (wp.texture.clone(), wp.has_alpha));
                    (vec![Element::from(wp.clone())], direct)
                } else {
                    let mut raw_surfaces: Vec<Surface> = Vec::new();
                    for layer in below.iter().flat_map(|l| map.layers_on(*l).rev()) {
                        let Some(geometry) = map.layer_geometry(layer) else {
                            continue;
                        };
                        let at = geometry.loc.to_physical_precise_round(scale);
                        raw_surfaces
                            .extend(layer.render_elements::<Surface>(renderer, at, scale, 1.0));
                    }
                    let direct = if single_shm_wallpaper && raw_surfaces.len() == 1 {
                        let elem = &raw_surfaces[0];
                        if elem.geometry(scale) == Rectangle::from_size(pixels)
                            && elem.transform() == Transform::Normal
                            && let WaylandSurfaceTexture::Texture(tex) = elem.texture()
                            && !tex.is_y_inverted()
                            && tex.size().w == pixels.w
                            && tex.size().h == pixels.h
                            && elem.src() == Rectangle::from_size(tex.size().to_f64())
                        {
                            let has_alpha = matches!(
                                tex.format(),
                                Some(
                                    Fourcc::Argb8888
                                        | Fourcc::Abgr8888
                                        | Fourcc::Rgba8888
                                        | Fourcc::Bgra8888
                                )
                            );
                            Some((tex.clone(), has_alpha))
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    (raw_surfaces.into_iter().map(Element::from).collect(), direct)
                };
                let raw = finish(raw_below, Point::default());
                let background = style.background.into();
                let direct = direct_tex
                    .as_ref()
                    .map(|(texture, has_alpha)| DirectWallpaper { texture, has_alpha: *has_alpha });
                let made = Backdrop::update(
                    backdrop_slot,
                    renderer,
                    shaders,
                    &raw,
                    direct,
                    pixels,
                    scale.x,
                    blur_cfg,
                    background,
                    None, // The blur metric counts live blur only.
                );
                if let Err(e) = made {
                    tracing::warn!("blur: {e:#}");
                    *backdrop_slot = None;
                }
            }
            let backdrop = backdrop_slot.as_ref()?;
            let half = backdrop.half_texture();
            let out = backdrop.output_size();
            let sx = half.size().w as f64 / out.w.max(1) as f64;
            let sy = half.size().h as f64 / out.h.max(1) as f64;
            Some(Element::from(BackdropPicture {
                id: match &material {
                    Some(_) => id.namespaced(2 + Worn::namespace(material.as_ref())),
                    None => id.clone(),
                },
                commit: material.as_ref().and_then(|m| m.ticks).unwrap_or(backdrop.commit),
                shaders: shaders.clone(),
                texture: half.clone(),
                src: Rectangle::new(
                    (clip.loc.x as f64 * sx, clip.loc.y as f64 * sy).into(),
                    (clip.size.w as f64 * sx, clip.size.h as f64 * sy).into(),
                ),
                dst: clip,
                window: clip,
                radius,
                alpha,
                blur: blur_cfg,
                material,
            }))
        };
        let now = std::time::Instant::now();
        let keep_pieces = style.animations.enabled && shaders.is_some();

        let mut popups: Vec<Element> = Vec::new();
        let mut tiles: Vec<Element> = Vec::new();
        // How much of `tiles` belongs above what slides away.
        let mut above = None;
        for (i, id) in stack.iter().enumerate().rev() {
            if lowest_sticky.is_none_or(|lowest| i < lowest) {
                above.get_or_insert(tiles.len());
            }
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
            let fullscreen = mapped.kind == WindowKind::Fullscreen;
            let need_solid = keep_pieces || (blur.is_some() && mapped.look.blur && !fullscreen);
            let solid_now = need_solid
                && opacity >= 1.0
                && contents.rest.is_empty()
                && contents.stretch == Scale::from(1.0)
                && cover(&elements, clip, scale);
            let pivot = clip.loc;
            // Under a tab strip or fullscreen, corners stay square.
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
                let material = wear(&mapped.look.material, active);
                let (id, kind) = (&mapped.backdrop, mapped.kind);
                tiles.extend(behind(renderer, id, kind, clip, radius, fade, material));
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
        let below_sticky = tiles.split_off(above.unwrap_or(tiles.len()));
        let (mut fading, mut sliding): (Vec<Element>, Vec<Element>) = Default::default();
        let shown = self.ghosts.iter_mut().filter(|g| g.output == screen.id);
        for (ghost, shaders) in shown.rev().filter_map(|g| Some((g, shaders?))) {
            let leaving = if ghost.slides { &mut sliding } else { &mut fading };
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
                let material = wear(&ghost.material, false);
                let (id, kind) = (&ghost.backdrop, ghost.kind);
                leaving.extend(behind(renderer, id, kind, clip, radius, fade, material));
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
        all.append(&mut fading);
        all.append(&mut tiles);
        all.append(&mut sliding);
        all.extend(below_sticky);
        all.append(&mut underlay);
        self.render_stack = stack;
        let all = finish(all, offset);
        self.materials.keep_moving(&self.loop_handle);
        all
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
