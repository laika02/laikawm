//! Runs laikawm as a window of a host compositor, through winit.

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        renderer::gles::GlesRenderer,
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    reexports::{
        calloop::LoopHandle,
        winit::{dpi::LogicalSize, window::WindowAttributes},
    },
};

use crate::state::State;

pub type Backend = WinitGraphicsBackend<GlesRenderer>;

pub fn init(handle: &LoopHandle<'static, State>) -> Result<Backend> {
    let attributes = WindowAttributes::default()
        .with_surface_size(LogicalSize::new(1280.0, 800.0))
        .with_title("laikawm (nested)");
    let (backend, source) = winit::init_from_attributes::<GlesRenderer>(attributes)
        .map_err(|e| anyhow!("cannot open the nested window: {e}"))?;
    handle
        .insert_source(source, |event, _, state| match event {
            WinitEvent::Resized { .. } => state.output_resized(),
            WinitEvent::Input(event) => state.process_input(event),
            WinitEvent::Redraw => state.redraw(),
            WinitEvent::CloseRequested => state.quit(),
            // The host swallows releases while we are unfocused.
            WinitEvent::Focus(focused) => state.host_focus_changed(focused),
        })
        .map_err(|e| anyhow!("winit source: {e}"))?;
    Ok(backend)
}
