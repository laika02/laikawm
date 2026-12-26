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

use crate::{
    canvas::{Canvas, width},
    state::State,
};

const LINES: [(&str, f32); 3] = [
    ("Quit laikawm?", 17.0),
    ("All programs will close", 12.0),
    ("Enter quits, Esc cancels", 12.0),
];
const WIDTH: i32 = 280;
const HEIGHT: i32 = 116;

/// The picture, by how many pixels a logical one has.
#[derive(Default)]
pub struct Prompt(HashMap<i32, MemoryRenderBuffer>);

fn draw(zoom: i32) -> Vec<u8> {
    let grey = |value: f32| [value, value, value, 1.0];
    let mut canvas = Canvas::new(WIDTH, HEIGHT, zoom);
    canvas.fill([0, 0, WIDTH, HEIGHT], 12.0, grey(0.25));
    canvas.fill([1, 1, WIDTH - 2, HEIGHT - 2], 11.0, grey(0.045));
    for (i, ((text, size), y)) in LINES.iter().zip([40, 66, 90]).enumerate() {
        let x = (WIDTH as f32 - width(text, *size)) / 2.0;
        canvas.write(x, y, text, *size, grey(if i == 0 { 0.95 } else { 0.62 }));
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
        assert!(
            LINES.iter().all(|(l, size)| (50.0..WIDTH as f32 - 24.0).contains(&width(l, *size)))
        );
        assert_eq!(draw(2).len(), (WIDTH * HEIGHT * 16) as usize);
    }
}
