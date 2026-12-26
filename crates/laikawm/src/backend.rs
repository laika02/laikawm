//! The two ways laikawm can reach a screen.

use smithay::backend::renderer::gles::GlesRenderer;

use crate::{native::Native, nested::Nested, state::State};

pub enum Backend {
    Nested(Box<Nested>),
    Native(Box<Native>),
}

impl Backend {
    pub fn renderer(&mut self) -> &mut GlesRenderer {
        match self {
            Self::Nested(nested) => nested.window.renderer(),
            Self::Native(native) => &mut native.renderer,
        }
    }

    pub fn nested(&mut self) -> Option<&mut Nested> {
        match self {
            Self::Nested(nested) => Some(nested),
            Self::Native(_) => None,
        }
    }

    pub fn native(&mut self) -> Option<&mut Native> {
        match self {
            Self::Nested(_) => None,
            Self::Native(native) => Some(native),
        }
    }

    pub fn is_native(&self) -> bool {
        matches!(self, Self::Native(_))
    }

    /// Whether anything we draw can currently be seen: neither switched to
    /// another virtual terminal nor powered off.
    pub fn is_showing(&self) -> bool {
        match self {
            Self::Nested(_) => true,
            Self::Native(native) => native.is_showing(),
        }
    }
}

impl State {
    /// Requests one frame. Nothing is drawn while nothing asks for it.
    pub fn queue_redraw(&mut self) {
        match &mut self.backend {
            Backend::Nested(nested) => nested.queue_redraw(),
            Backend::Native(native) => native.queue_redraw(),
        }
    }
}
