//! Screenshots and recordings through ext-image-copy-capture.
//!
//! Frames are produced when something on the source changed, and refused
//! while the session is locked.

use anyhow::{Result, anyhow, bail};
use smithay::{
    backend::{
        allocator::{Fourcc, dmabuf::Dmabuf},
        drm::DrmNode,
        egl::EGLDevice,
        renderer::{
            Bind, BufferType, Color32F, ExportMem, Offscreen, buffer_type,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexture},
            sync::SyncPoint,
        },
    },
    output::{Output, WeakOutput},
    reexports::{
        calloop::{Interest, Mode, PostAction, generic::Generic},
        wayland_server::protocol::{wl_buffer::WlBuffer, wl_shm},
    },
    utils::{Buffer, Physical, Rectangle, Size, Transform},
    wayland::{
        dmabuf::get_dmabuf,
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
        image_capture_source::{
            ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler,
            OutputCaptureSourceState, ToplevelCaptureSourceHandler, ToplevelCaptureSourceState,
        },
        image_copy_capture::{
            BufferConstraints, CaptureFailureReason, DmabufConstraints, Frame, FrameRef,
            ImageCopyCaptureHandler, ImageCopyCaptureState, Session, SessionRef,
        },
        shm::with_buffer_contents_mut,
    },
};
use wm_core::WindowId;

use crate::{render::OutputElement, state::State};

const FORMATS: [(Fourcc, wl_shm::Format); 2] =
    [(Fourcc::Xrgb8888, wl_shm::Format::Xrgb8888), (Fourcc::Argb8888, wl_shm::Format::Argb8888)];

/// One client's ongoing capture of one source.
pub struct Capture {
    session: Session,
    /// Tells whether the source changed since the last frame.
    changes: OutputDamageTracker,
    size: Extent,
    waiting: Option<Frame>,
    /// The first frame is due at once, changed or not.
    fresh: bool,
    canvas: Option<Canvas>,
}

/// The last picture drawn for a client that wants it in shared memory, so that
/// only what has changed since must be drawn again.
struct Canvas {
    texture: GlesTexture,
    tracker: OutputDamageTracker,
}

impl Capture {
    /// Whether the client has asked for a frame that is still due.
    pub fn is_waiting(&self) -> bool {
        self.waiting.is_some()
    }
}

/// How large a picture of a source is, and the scale it is drawn at.
#[derive(Clone, Copy, PartialEq)]
struct Extent {
    pixels: Size<i32, Physical>,
    scale: f64,
}

impl Extent {
    fn tracker(self) -> OutputDamageTracker {
        OutputDamageTracker::new(self.pixels, self.scale, Transform::Normal)
    }
}

enum Source {
    Output(usize),
    Window(WindowId),
}

impl ImageCaptureSourceHandler for State {}

impl OutputCaptureSourceHandler for State {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_state
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

impl ToplevelCaptureSourceHandler for State {
    fn toplevel_capture_source_state(&mut self) -> &mut ToplevelCaptureSourceState {
        &mut self.toplevel_capture_state
    }

    fn toplevel_source_created(
        &mut self,
        source: ImageCaptureSource,
        window: ForeignToplevelHandle,
    ) {
        if let Some(id) = window.user_data().get::<WindowId>() {
            source.user_data().insert_if_missing(|| *id);
        }
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.foreign_toplevel_state
    }
}

impl ImageCopyCaptureHandler for State {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.copy_capture_state
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let source = self.find_source(source)?;
        let size = self.source_size(&source)?;
        Some(self.constraints(size.pixels))
    }

    fn new_session(&mut self, session: Session) {
        let size = self.find_source(&session.source()).and_then(|s| self.source_size(&s));
        // Dropping the session tells the client that the source is gone.
        let Some(size) = size else { return };
        let changes = size.tracker();
        self.captures.push(Capture {
            session,
            changes,
            size,
            waiting: None,
            fresh: true,
            canvas: None,
        });
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        if let Some(profiler) = &mut self.profiler {
            profiler.capture.requests += 1;
        }
        match self.captures.iter_mut().find(|c| c.session == *session) {
            Some(capture) => {
                capture.waiting = Some(frame);
                self.queue_redraw();
            }
            None => frame.fail(CaptureFailureReason::Stopped),
        }
    }

    fn frame_aborted(&mut self, frame: FrameRef) {
        for capture in &mut self.captures {
            capture.waiting.take_if(|f| *f == frame);
        }
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        self.captures.retain(|c| c.session != session);
    }
}

fn is_shm(buffer: &WlBuffer) -> bool {
    matches!(buffer_type(buffer), Some(BufferType::Shm))
}

impl State {
    fn find_source(&self, source: &ImageCaptureSource) -> Option<Source> {
        if let Some(id) = source.user_data().get::<WindowId>() {
            return self.windows.contains_key(id).then_some(Source::Window(*id));
        }
        let output = source.user_data().get::<WeakOutput>()?.upgrade()?;
        self.screens.iter().position(|s| s.output == output).map(Source::Output)
    }

    fn source_size(&self, source: &Source) -> Option<Extent> {
        let (pixels, scale) = match source {
            Source::Output(index) => {
                let screen = &self.screens[*index];
                (screen.pixels(), screen.output.current_scale().fractional_scale())
            }
            Source::Window(id) => {
                let mapped = self.windows.get(id)?;
                let c = mapped.content();
                let scale = self.window_scale(mapped);
                let size = Size::<i32, smithay::utils::Logical>::from((c.w, c.h));
                (size.to_physical_precise_round(scale), scale)
            }
        };
        (pixels.w > 0 && pixels.h > 0).then_some(Extent { pixels, scale })
    }

    fn constraints(&mut self, size: Size<i32, Physical>) -> BufferConstraints {
        let egl = self.backend.renderer().egl_context();
        let node: Option<DrmNode> = EGLDevice::device_for_display(egl.display())
            .ok()
            .and_then(|device| device.try_get_render_node().ok().flatten());
        let renderable = egl.dmabuf_render_formats();
        let formats = FORMATS.map(|(fourcc, _)| {
            let modifiers = renderable.iter().filter(|f| f.code == fourcc).map(|f| f.modifier);
            (fourcc, modifiers.collect::<Vec<_>>())
        });
        let formats: Vec<_> = formats.into_iter().filter(|(_, m)| !m.is_empty()).collect();
        BufferConstraints {
            size: (size.w, size.h).into(),
            shm: FORMATS.map(|(_, shm)| shm).to_vec(),
            dma: node
                .filter(|_| !formats.is_empty())
                .map(|node| DmabufConstraints { node, formats }),
        }
    }

    /// Completes the captures whose sources have changed. Runs with every
    /// drawn frame.
    pub fn serve_captures(&mut self) {
        if !self.captures.iter().any(Capture::is_waiting) {
            return;
        }
        let mut captures = std::mem::take(&mut self.captures);
        captures.retain_mut(|capture| {
            if !capture.is_waiting() {
                return true;
            }
            if self.lock.is_active() {
                if let Some(frame) = capture.waiting.take() {
                    frame.fail(CaptureFailureReason::Unknown);
                }
                capture.canvas = None;
                return true;
            }
            let source = self.find_source(&capture.session.source());
            let Some((source, size)) = source.and_then(|s| {
                let size = self.source_size(&s)?;
                Some((s, size))
            }) else {
                // The source is gone. Dropping the session says so.
                return false;
            };
            if size != capture.size {
                capture.size = size;
                capture.changes = size.tracker();
                capture.fresh = true;
                capture.canvas = None;
                capture.session.update_constraints(self.constraints(size.pixels));
            }
            self.serve_capture(capture, source);
            true
        });
        // Nothing above runs client callbacks that could have added one.
        self.captures = captures;
    }

    fn serve_capture(&mut self, capture: &mut Capture, source: Source) {
        let (elements, background) = match source {
            Source::Output(index) => {
                let cursor = capture.session.draw_cursor();
                (self.output_elements(index, (0, 0).into(), cursor), self.clear_color())
            }
            Source::Window(id) => (self.window_capture_elements(id), Color32F::TRANSPARENT),
        };
        let changed = capture.changes.damage_output(1, &elements);
        let unchanged = matches!(changed, Ok((None, _)));
        if unchanged && !capture.fresh {
            if let Some(profiler) = &mut self.profiler {
                profiler.capture.unchanged += 1;
            }
            return;
        }
        let Some(frame) = capture.waiting.take() else {
            return;
        };
        capture.fresh = false;
        let buffer = frame.buffer();
        let shm = is_shm(&buffer);
        let result = if shm {
            let (renderer, size) = (self.backend.renderer(), capture.size);
            // Taken, so that none is left after an error.
            let canvas = match capture.canvas.take() {
                Some(canvas) => Ok(canvas),
                None => Canvas::new(renderer, size),
            };
            canvas.and_then(|mut canvas| {
                canvas.copy(renderer, &buffer, size, &elements, background)?;
                capture.canvas = Some(canvas);
                Ok(SyncPoint::signaled())
            })
        } else {
            match get_dmabuf(&buffer) {
                Ok(dmabuf) => {
                    let mut dmabuf = dmabuf.clone();
                    let renderer = self.backend.renderer();
                    draw_into(renderer, &mut dmabuf, capture.size, &elements, background)
                }
                Err(e) => Err(anyhow!("unknown kind of buffer: {e}")),
            }
        };
        match result {
            Ok(done) => {
                if let Some(profiler) = &mut self.profiler {
                    if shm {
                        profiler.capture.served_shm += 1;
                    } else {
                        profiler.capture.served_dmabuf += 1;
                    }
                }
                self.deliver(frame, done);
            }
            Err(e) => {
                if let Some(profiler) = &mut self.profiler {
                    profiler.capture.failed += 1;
                }
                tracing::warn!("capture: {e:#}");
                frame.fail(CaptureFailureReason::Unknown);
            }
        }
    }
}

impl State {
    /// Tells the client that its picture is there once the GPU has drawn it. Nothing
    /// here waits for that: it can take most of a refresh.
    fn deliver(&mut self, frame: Frame, done: SyncPoint) {
        let time = self.clock.now();
        let Some(fence) = done.export() else {
            match done.wait() {
                Ok(()) => frame.success(Transform::Normal, None, time),
                Err(_) => frame.fail(CaptureFailureReason::Unknown),
            }
            return;
        };
        let mut frame = Some(frame);
        // Readable once it is signaled.
        let source = Generic::new(fence, Interest::READ, Mode::Level);
        let watch = self.loop_handle.insert_source(source, move |_, _, _| {
            if let Some(frame) = frame.take() {
                frame.success(Transform::Normal, None, time);
            }
            Ok(PostAction::Remove)
        });
        // The frame went with the source, and has failed by that.
        if let Err(e) = watch {
            tracing::warn!("capture: cannot wait for the GPU: {e}");
        }
    }
}

/// Draws all of it, or with an `age` of 1 what changed since `tracker` last
/// drew into `target`.
fn draw<T>(
    renderer: &mut GlesRenderer,
    target: &mut T,
    tracker: &mut OutputDamageTracker,
    age: usize,
    elements: &[OutputElement],
    background: Color32F,
) -> Result<SyncPoint>
where
    GlesRenderer: Bind<T>,
{
    let mut framebuffer = renderer.bind(target).map_err(|e| anyhow!("bind: {e}"))?;
    let result = tracker
        .render_output(renderer, &mut framebuffer, age, elements, background)
        .map_err(|e| anyhow!("draw: {e}"))?;
    Ok(result.sync)
}

fn draw_into(
    renderer: &mut GlesRenderer,
    target: &mut Dmabuf,
    size: Extent,
    elements: &[OutputElement],
    background: Color32F,
) -> Result<SyncPoint> {
    draw(renderer, target, &mut size.tracker(), 0, elements, background)
}

impl Canvas {
    fn new(renderer: &mut GlesRenderer, size: Extent) -> Result<Self> {
        let extent: Size<i32, Buffer> = (size.pixels.w, size.pixels.h).into();
        let texture = renderer
            .create_buffer(Fourcc::Abgr8888, extent)
            .map_err(|e| anyhow!("texture: {e}"))?;
        Ok(Self { texture, tracker: size.tracker() })
    }

    /// Brings the picture up to date and hands it to the client.
    fn copy(
        &mut self,
        renderer: &mut GlesRenderer,
        buffer: &WlBuffer,
        size: Extent,
        elements: &[OutputElement],
        background: Color32F,
    ) -> Result<()> {
        // A new tracker draws everything, whatever the age. Reading back waits for it.
        let _ = draw(renderer, &mut self.texture, &mut self.tracker, 1, elements, background)?;
        copy_to_shm(renderer, &mut self.texture, buffer, size)
    }
}

fn copy_to_shm(
    renderer: &mut GlesRenderer,
    texture: &mut GlesTexture,
    buffer: &WlBuffer,
    size: Extent,
) -> Result<()> {
    let extent: Size<i32, Buffer> = (size.pixels.w, size.pixels.h).into();
    let framebuffer = renderer.bind(texture).map_err(|e| anyhow!("bind: {e}"))?;
    let region = Rectangle::from_size(extent);
    // Same layout for Argb8888 and Xrgb8888.
    let mapping = renderer
        .copy_framebuffer(&framebuffer, region, Fourcc::Argb8888)
        .map_err(|e| anyhow!("read back: {e}"))?;
    drop(framebuffer);
    let pixels = renderer.map_texture(&mapping).map_err(|e| anyhow!("read back: {e}"))?;
    let copied = with_buffer_contents_mut(buffer, |target, length, data| {
        let row = size.pixels.w as usize * 4;
        let (stride, offset) = (data.stride as usize, data.offset as usize);
        let rows = size.pixels.h as usize;
        let fits = data.width == size.pixels.w
            && data.height == size.pixels.h
            && stride >= row
            && offset + stride * (rows - 1) + row <= length
            && pixels.len() >= row * rows;
        if !fits {
            bail!("the buffer does not match");
        }
        for (y, line) in pixels.chunks_exact(row).take(rows).enumerate() {
            // SAFETY: `fits` keeps every row inside the client's buffer, which
            // does not overlap our own copy.
            unsafe {
                std::ptr::copy_nonoverlapping(line.as_ptr(), target.add(offset + y * stride), row)
            };
        }
        Ok(())
    });
    copied.map_err(|e| anyhow!("client buffer: {e}"))?
}
