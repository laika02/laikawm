//! The two ways laikawm can reach a screen.

use smithay::backend::renderer::gles::GlesRenderer;

use wm_core::OutputId;

use crate::{native::Native, nested::Nested, outputs::Screen, state::State};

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

impl Backend {
    pub fn outputs_pending_preupload(&self, screens: &[Screen]) -> Vec<OutputId> {
        match self {
            Self::Native(native) => native.outputs_pending_preupload(screens),
            Self::Nested(nested) if nested.is_redraw_queued() => {
                screens.iter().map(|s| s.id).collect()
            }
            Self::Nested(_) => Vec::new(),
        }
    }
}

impl State {
    /// Requests one frame. Nothing is drawn while nothing asks for it.
    pub fn queue_redraw(&mut self) {
        if let Some(profiler) = &mut self.profiler {
            for screen in &self.screens {
                profiler.record_redraw_request(&screen.output.name());
            }
        }
        match &mut self.backend {
            Backend::Nested(nested) => nested.queue_redraw(),
            Backend::Native(native) => native.queue_redraw(),
        }
    }
}
