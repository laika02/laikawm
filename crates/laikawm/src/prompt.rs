//! Asks before quitting. Drawn by the compositor itself, so that the way out
//! does not depend on another program.

use std::collections::HashMap;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
            gles::GlesRenderer,
        },
    },
    utils::{Physical, Rectangle, Size, Transform},
};

use crate::{canvas::Canvas, state::State};

const LINES: [&str; 3] = ["QUIT LAIKAWM?", "ALL PROGRAMS WILL CLOSE", "ENTER QUITS  ESC CANCELS"];
const WIDTH: i32 = 12 * 24 + 48;
const HEIGHT: i32 = 112;

/// The picture, by how many pixels a logical one has.
#[derive(Default)]
pub struct Prompt(HashMap<i32, MemoryRenderBuffer>);

fn draw(zoom: i32) -> Vec<u8> {
    let mut canvas = Canvas::new(WIDTH, HEIGHT, zoom, [150, 150, 150, 255]);
    canvas.fill(2, 2, WIDTH - 4, HEIGHT - 4, [16, 16, 16, 255]);
    for (text, y) in LINES.iter().zip([20, 48, 76]) {
        // The gap after the last letter does not count.
        let x = (WIDTH - 12 * text.len() as i32 + 2) / 2;
        canvas.write(x, y, text, [230, 230, 230, 255]);
    }
    canvas.bytes
}

impl Prompt {
    pub fn element(
        &mut self,
        renderer: &mut GlesRenderer,
        pixels: Size<i32, Physical>,
        scale: f64,
    ) -> Option<MemoryRenderBufferRenderElement<GlesRenderer>> {
        let zoom = scale.ceil().max(1.0) as i32;
        let size = (WIDTH * zoom, HEIGHT * zoom);
        let buffer = self.0.entry(zoom).or_insert_with(|| {
            let normal = Transform::Normal;
            MemoryRenderBuffer::from_slice(&draw(zoom), Fourcc::Abgr8888, size, 1, normal, None)
        });
        let middle = |all: i32, part: i32| ((all as f64 - part as f64 * scale) / 2.0).round();
        let at = (middle(pixels.w, WIDTH), middle(pixels.h, HEIGHT));
        let whole = Rectangle::from_size((size.0 as f64, size.1 as f64).into());
        let shown = Some((WIDTH, HEIGHT).into());
        let kind = Kind::Unspecified;
        MemoryRenderBufferRenderElement::from_buffer(
            renderer,
            at,
            buffer,
            None,
            Some(whole),
            shown,
            kind,
        )
        .inspect_err(|e| tracing::warn!("prompt: {e}"))
        .ok()
    }
}

impl State {
    pub fn ask_to_quit(&mut self) {
        self.prompt = Some(Prompt::default());
        self.queue_redraw();
    }

    pub fn dismiss_prompt(&mut self) {
        if self.prompt.take().is_some() {
            self.queue_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_fits() {
        assert!(LINES.iter().all(|l| 12 * l.len() as i32 <= WIDTH - 24));
        assert_eq!(draw(2).len(), (WIDTH * HEIGHT * 16) as usize);
    }
}
