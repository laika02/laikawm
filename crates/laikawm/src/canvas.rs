//! Rounded boxes and text, for what the compositor itself has to say.

use std::sync::LazyLock;

use ab_glyph::{Font, FontRef, Glyph, PxScale, ScaleFont, point};
use wm_config::Color;

/// JetBrains Mono, printable ASCII only. Licence: `assets/JetBrainsMono-OFL.txt`.
static FONT: LazyLock<Option<FontRef<'static>>> = LazyLock::new(|| {
    FontRef::try_from_slice(include_bytes!("../assets/JetBrainsMono-Medium-ascii.ttf")).ok()
});

/// RGBA pixels with premultiplied alpha. Coordinates are logical.
pub struct Canvas {
    pub bytes: Vec<u8>,
    width: i32,
    height: i32,
    zoom: i32,
}

/// Between two colors.
pub fn mix(a: Color, b: Color, at: f32) -> Color {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * at)
}

fn font(size: f32) -> Option<(&'static FontRef<'static>, PxScale)> {
    let font = FONT.as_ref()?;
    // The library wants the height of a line, not of the letters' square.
    let line = font.height_unscaled() / font.units_per_em()?;
    Some((font, PxScale::from(size * line)))
}

/// How wide a text is, in logical pixels.
pub fn width(text: &str, size: f32) -> f32 {
    let Some((font, scale)) = font(size) else { return 0.0 };
    let font = font.as_scaled(scale);
    text.chars().map(|c| font.h_advance(font.glyph_id(c))).sum()
}

impl Canvas {
    /// A transparent one.
    pub fn new(width: i32, height: i32, zoom: i32) -> Self {
        let bytes = vec![0; (width * height * zoom * zoom * 4) as usize];
        Self { bytes, width, height, zoom }
    }

    /// Replaces a pixel, as far as `cover` says. The color is not
    /// premultiplied.
    fn put(&mut self, x: i32, y: i32, color: Color, cover: f32) {
        let (w, h) = (self.width * self.zoom, self.height * self.zoom);
        if !(0..w).contains(&x) || !(0..h).contains(&y) {
            return;
        }
        let at = ((y * w + x) * 4) as usize;
        let [r, g, b, a] = color;
        for (byte, new) in self.bytes[at..at + 4].iter_mut().zip([r * a, g * a, b * a, a]) {
            let old = *byte as f32;
            *byte = (old + (new * 255.0 - old) * cover.clamp(0.0, 1.0)).round() as u8;
        }
    }

    /// Replaces part of a row of pixels.
    fn span(&mut self, y: i32, from: i32, to: i32, color: Color) {
        let (w, h) = (self.width * self.zoom, self.height * self.zoom);
        let (from, to) = (from.clamp(0, w), to.clamp(0, w));
        if from >= to || !(0..h).contains(&y) {
            return;
        }
        let [r, g, b, a] = color;
        let new = [r * a, g * a, b * a, a].map(|v| (v * 255.0).round() as u8);
        let at = |x: i32| ((y * w + x) * 4) as usize;
        self.bytes[at(from)..at(to)].as_chunks_mut().0.fill(new);
    }

    /// A box with round corners.
    pub fn fill(&mut self, [x, y, w, h]: [i32; 4], radius: f32, color: Color) {
        let z = self.zoom;
        let (x, y, w, h) = (x * z, y * z, w * z, h * z);
        let r = (radius * z as f32).min(w as f32 / 2.0).min(h as f32 / 2.0);
        // Only the corners need a closer look.
        let corner = r.ceil() as i32;
        for row in 0..h {
            if (corner..h - corner).contains(&row) {
                self.span(y + row, x, x + w, color);
                continue;
            }
            self.span(y + row, x + corner, x + w - corner, color);
            for column in (0..corner).chain((w - corner).max(corner)..w) {
                let from_corner = |at: i32, length: i32| {
                    let edge = (at as f32 + 0.5).min(length as f32 - at as f32 - 0.5);
                    (r - edge).max(0.0)
                };
                let distance = from_corner(column, w).hypot(from_corner(row, h));
                self.put(x + column, y + row, color, r - distance + 0.5);
            }
        }
    }

    /// Text that starts at `x`, standing on the line `y`.
    pub fn write(&mut self, x: f32, y: i32, text: &str, size: f32, color: Color) {
        let z = self.zoom as f32;
        let Some((font, scale)) = font(size * z) else { return };
        let mut at = x * z;
        for c in text.chars() {
            let id = font.glyph_id(c);
            let glyph: Glyph = id.with_scale_and_position(scale, point(at, y as f32 * z));
            at += font.as_scaled(scale).h_advance(id);
            let Some(outline) = font.outline_glyph(glyph) else { continue };
            let corner = outline.px_bounds().min;
            outline.draw(|dx, dy, cover| {
                self.put(corner.x as i32 + dx as i32, corner.y as i32 + dy as i32, color, cover);
            });
        }
    }

    /// Text that ends at `x`.
    pub fn write_before(&mut self, x: f32, y: i32, text: &str, size: f32, color: Color) {
        self.write(x - width(text, size), y, text, size, color);
    }
}
