//! The pointer image, where the host does not draw it for us.

use std::{cell::OnceCell, collections::HashMap};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::render_elements_from_surface_tree,
            },
            gles::GlesRenderer,
        },
    },
    input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData},
    utils::{IsAlive, Logical, Physical, Point, Rectangle, Scale, Size, Transform},
    wayland::compositor::with_states,
};
use xcursor::{CursorTheme, parser::parse_xcursor};

use crate::{render::Element, state::State};

struct Image {
    buffer: MemoryRenderBuffer,
    /// In pixels of the image.
    size: Size<i32, Physical>,
    hotspot: Point<i32, Physical>,
    /// The cursor size it is meant for. The image itself is often larger.
    nominal: u32,
}

impl Image {
    /// Its size, and its hotspot on the screen, when shown as a cursor of
    /// `size` logical pixels.
    fn fit(&self, size: u32, scale: f64) -> (Size<i32, Logical>, Point<i32, Physical>) {
        let factor = size as f64 / self.nominal.max(1) as f64;
        let shown = self.size.to_f64().to_logical(1.0).upscale(factor).to_i32_round();
        (shown, self.hotspot.to_f64().upscale(factor * scale).to_i32_round())
    }
}

/// Named cursors, loaded from the theme when first needed.
pub struct Cursors {
    theme: CursorTheme,
    pub theme_name: String,
    /// Logical pixels.
    pub size: u32,
    /// By shape and size in pixels.
    images: HashMap<(CursorIcon, u32), Option<Image>>,
    fallback: OnceCell<Image>,
}

/// The only format that displays take for a pointer of its own plane. With any
/// other, it would be drawn into the picture, again for each movement.
const FORMAT: Fourcc = Fourcc::Argb8888;

/// From red, green, blue, alpha to the order in memory of `FORMAT`.
fn reordered(mut pixels: Vec<u8>) -> Vec<u8> {
    pixels.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    pixels
}

fn from_theme(theme: &CursorTheme, icon: CursorIcon, pixels: u32) -> Option<Image> {
    let names = std::iter::once(icon.name()).chain(icon.alt_names().iter().copied());
    let path = names.into_iter().find_map(|name| theme.load_icon(name))?;
    let images = parse_xcursor(&std::fs::read(path).ok()?)?;
    // Animated cursors stand still at their first image.
    let image = images.iter().min_by_key(|i| i.size.abs_diff(pixels))?;
    let size = (image.width as i32, image.height as i32);
    let bytes = reordered(image.pixels_rgba.clone());
    let buffer = MemoryRenderBuffer::from_slice(&bytes, FORMAT, size, 1, Transform::Normal, None);
    let hotspot = (image.xhot as i32, image.yhot as i32).into();
    Some(Image { buffer, size: size.into(), hotspot, nominal: image.size })
}

/// A plain arrow, for systems without any cursor theme.
fn drawn() -> Image {
    const N: i32 = 24;
    let mut pixels = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let inside = x <= y && x + y / 2 < N * 3 / 4 && y < 20;
            let edge = x == 0 || x == y || y == 19 || x + y / 2 == N * 3 / 4 - 1;
            let value = if edge { 0 } else { 255 };
            let alpha = if inside { 255 } else { 0 };
            pixels.extend([value.min(alpha), value.min(alpha), value.min(alpha), alpha]);
        }
    }
    let buffer =
        MemoryRenderBuffer::from_slice(&pixels, FORMAT, (N, N), 1, Transform::Normal, None);
    Image { buffer, size: (N, N).into(), hotspot: (0, 0).into(), nominal: N as u32 }
}

impl Cursors {
    pub fn new(theme: Option<&str>, size: Option<u32>) -> Self {
        let env = |name| std::env::var(name).ok().filter(|v| !v.is_empty());
        let theme_name =
            theme.map(Into::into).or(env("XCURSOR_THEME")).unwrap_or_else(|| "default".into());
        let from_env = env("XCURSOR_SIZE").and_then(|s| s.parse().ok());
        Self {
            theme: CursorTheme::load(&theme_name),
            theme_name,
            size: size.or(from_env).unwrap_or(24).clamp(8, 256),
            images: HashMap::new(),
            fallback: OnceCell::new(),
        }
    }

    fn get(&mut self, icon: CursorIcon, scale: f64) -> &Image {
        let pixels = (self.size as f64 * scale).round() as u32;
        for icon in [icon, CursorIcon::Default] {
            let theme = &self.theme;
            self.images.entry((icon, pixels)).or_insert_with(|| from_theme(theme, icon, pixels));
        }
        let find = |icon| self.images.get(&(icon, pixels)).and_then(Option::as_ref);
        let found = find(icon).or_else(|| find(CursorIcon::Default));
        found.unwrap_or_else(|| self.fallback.get_or_init(drawn))
    }
}

impl State {
    /// Whether we have to draw the pointer. Named shapes are left to the host
    /// compositor if there is one.
    pub fn draws_cursor(&self) -> bool {
        match &self.cursor {
            CursorImageStatus::Hidden => false,
            CursorImageStatus::Named(_) => self.backend.is_native(),
            CursorImageStatus::Surface(_) => true,
        }
    }

    /// The pointer and what is being dragged with it. `corner` is the
    /// output's place in global coordinates.
    pub fn cursor_elements(
        &mut self,
        corner: Point<i32, Logical>,
        scale: Scale<f64>,
    ) -> Vec<Element> {
        let Some(at) = self.seat.get_pointer().map(|p| p.current_location()) else {
            return Vec::new();
        };
        let at = (at - corner.to_f64()).to_physical(scale);
        if matches!(&self.cursor, CursorImageStatus::Surface(s) if !s.alive()) {
            self.cursor = CursorImageStatus::default_named();
        }
        let renderer = self.backend.renderer();
        let mut surface_at = |surface, at: Point<f64, Physical>, kind| {
            let at = at.to_i32_round();
            render_elements_from_surface_tree::<GlesRenderer, Element>(
                renderer, surface, at, scale, 1.0, kind,
            )
        };
        let mut out = Vec::new();
        if let CursorImageStatus::Surface(surface) = &self.cursor {
            let hotspot = with_states(surface, |states| {
                let data = states.data_map.get::<CursorImageSurfaceData>()?;
                Some(data.lock().ok()?.hotspot)
            });
            let hotspot = hotspot.unwrap_or_default().to_f64().to_physical(scale);
            out.extend(surface_at(surface, at - hotspot, Kind::Cursor));
        }
        if let Some(icon) = self.dnd_icon.as_ref().filter(|i| i.alive()) {
            out.extend(surface_at(icon, at, Kind::Unspecified));
        }
        if let CursorImageStatus::Named(icon) = self.cursor
            && self.backend.is_native()
        {
            let size = self.cursors.size;
            let image = self.cursors.get(icon, scale.x);
            let (shown, hotspot) = image.fit(size, scale.x);
            let at = at.to_i32_round() - hotspot;
            // Without this only a corner of `shown` size is taken, magnified.
            let whole = Rectangle::from_size(image.size.to_f64().to_logical(1.0));
            let element = MemoryRenderBufferRenderElement::from_buffer(
                self.backend.renderer(),
                at.to_f64(),
                &image.buffer,
                None,
                Some(whole),
                Some(shown),
                Kind::Cursor,
            );
            match element {
                Ok(element) => out.insert(0, element.into()),
                Err(e) => tracing::warn!("pointer image: {e}"),
            }
        }
        out
    }

    /// Shows a pointer image from now on.
    pub fn set_cursor(&mut self, image: CursorImageStatus) {
        if let Some(nested) = self.backend.nested() {
            let window = nested.window.window();
            window.set_cursor_visible(matches!(image, CursorImageStatus::Named(_)));
            if let CursorImageStatus::Named(icon) = image {
                window.set_cursor(icon.into());
            }
        }
        self.cursor = image;
        self.queue_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_are_in_the_order_of_the_format() {
        // As a little-endian number, Argb8888 has alpha on top and blue below.
        let pixel = reordered(vec![0x11, 0x22, 0x33, 0xff, 1, 2, 3, 4]);
        assert_eq!(pixel, [0xff11_2233_u32.to_le_bytes(), 0x0401_0203_u32.to_le_bytes()].concat());
    }

    #[test]
    fn cursors_keep_their_size_at_any_scale() {
        // The drawn arrow is an image for size 24.
        let mut image = drawn();
        image.hotspot = (4, 2).into();
        assert_eq!(image.fit(24, 1.0), ((24, 24).into(), (4, 2).into()));
        assert_eq!(image.fit(24, 2.0), ((24, 24).into(), (8, 4).into()));
        // One made for twice the size, as is picked at scale 2.
        image.nominal = 48;
        image.size = (48, 48).into();
        assert_eq!(image.fit(24, 2.0), ((24, 24).into(), (4, 2).into()));
        assert_eq!(image.fit(48, 1.0), ((48, 48).into(), (4, 2).into()));
    }
}
