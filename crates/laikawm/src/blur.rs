//! Blur of what shows through translucent windows and layers.
//!
//! [`Live`] blurs whatever has been drawn below, again whenever that changes.
//! [`Backdrop`] is the cheaper alternative: one blurred copy of the wallpaper
//! per output, as if other windows were not there.
//!
//! Both paths run Dual Kawase downsampling and intermediate upsampling inside a
//! single batched GLES command stream (zero intermediate `glFlush`/sync fences),
//! and fuse the final full-resolution upsample pass directly into the rounded
//! compositing draw (`grow_surface`), eliminating the full-resolution `result`
//! texture and saving ~64 MB/frame of 4K bandwidth.

use std::{borrow::Cow, cell::RefCell};

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, BlitFrame as _, Color32F, Frame as _, FrameContext as _, Offscreen, Texture as _,
            TextureFilter,
            damage::OutputDamageTracker,
            element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
            gles::{
                GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform,
                ffi::{self, Gles2, types::GLuint},
            },
            utils::{CommitCounter, OpaqueRegions},
        },
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
};
use wm_config::Blur;

use crate::{
    effects::{KawasePipeline, Shaders, rounding},
    material::Worn,
    profiler::Probe,
    render::OutputElement,
};

/// What a blurred copy was made for.
#[derive(Clone, Copy, PartialEq)]
struct Key {
    size: Size<i32, Physical>,
    scale: f64,
    blur: Blur,
    background: Color32F,
}

pub struct Backdrop {
    key: Key,
    /// Tells whether the wallpaper changed.
    changes: OutputDamageTracker,
    /// Reusable Kawase blur pyramid; `workshop.half()` is `W/2 × H/2` ready
    /// for the fused final grow pass in [`BackdropPicture`].
    workshop: Workshop,
    pub commit: CommitCounter,
}

impl Backdrop {
    /// The half-resolution (`W/2 × H/2`) blurred texture feeding the fused
    /// final grow shader in [`BackdropPicture`].
    pub fn half_texture(&self) -> &GlesTexture {
        self.workshop.half()
    }

    pub fn output_size(&self) -> Size<i32, Physical> {
        self.key.size
    }
}

fn target(renderer: &mut GlesRenderer, size: Size<i32, Physical>) -> Result<GlesTexture> {
    let size: Size<i32, Buffer> = (size.w, size.h).into();
    renderer.create_buffer(Fourcc::Abgr8888, size).map_err(|e| anyhow!("texture: {e}"))
}

/// Normalized `[0, 1]^2` UV affine map matching Smithay's `build_texture_mat`.
fn uv_transform(transform: Transform) -> ([f32; 4], [f32; 2]) {
    match transform {
        Transform::Normal => ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0]),
        Transform::_90 => ([0.0, 1.0, -1.0, 0.0], [0.0, 1.0]),
        Transform::_180 => ([-1.0, 0.0, 0.0, -1.0], [1.0, 1.0]),
        Transform::_270 => ([0.0, -1.0, 1.0, 0.0], [1.0, 0.0]),
        Transform::Flipped => ([-1.0, 0.0, 0.0, 1.0], [1.0, 0.0]),
        Transform::Flipped90 => ([0.0, 1.0, 1.0, 0.0], [0.0, 0.0]),
        Transform::Flipped180 => ([1.0, 0.0, 0.0, -1.0], [0.0, 1.0]),
        Transform::Flipped270 => ([0.0, -1.0, -1.0, 0.0], [1.0, 1.0]),
    }
}

/// Uniforms for the fused final `grow_surface` draw sampling `half`.
fn grow_rounding_uniforms(
    half: &GlesTexture,
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    window: Rectangle<i32, Physical>,
    radius: f32,
    blur: Blur,
) -> [Uniform<'static>; 8] {
    let size = half.size();
    let [u0, u1, u2, u3, u4] = rounding(size.to_f64(), src, dst, window, radius);
    let reach = 0.5 * blur.radius as f32;
    let Blur { brightness, contrast, saturation, .. } = blur;
    [
        u0,
        u1,
        u2,
        u3,
        u4,
        Uniform::new("reach", [reach / size.w as f32, reach / size.h as f32]),
        Uniform::new("inset", [0.5 / size.w as f32, 0.5 / size.h as f32]),
        Uniform::new("adjust", [brightness as f32, contrast as f32, saturation as f32]),
    ]
}

/// The shader for the final draw, and all it needs to know.
fn last_step<'a>(
    shaders: &'a Shaders,
    material: Option<&'a Worn>,
    usual: &'a [Uniform<'static>],
) -> (&'a GlesTexProgram, Cow<'a, [Uniform<'static>]>) {
    match material {
        Some(worn) => (&worn.program, worn.uniforms(usual).into()),
        None => (&shaders.grow_surface, usual.into()),
    }
}

/// Saves and restores GLES state touched by [`run_kawase_in_context`].
struct SavedGlState {
    fbo: i32,
    viewport: [i32; 4],
    scissor_enabled: bool,
    blend_enabled: bool,
    program: i32,
    active_tex: i32,
    tex_2d: i32,
    array_buf: i32,
}

impl SavedGlState {
    unsafe fn save(gl: &Gles2) -> Self {
        let mut fbo = 0;
        let mut viewport = [0; 4];
        let mut program = 0;
        let mut active_tex = 0;
        let mut tex_2d = 0;
        let mut array_buf = 0;
        unsafe {
            gl.GetIntegerv(ffi::FRAMEBUFFER_BINDING, &mut fbo);
            gl.GetIntegerv(ffi::VIEWPORT, viewport.as_mut_ptr());
            let scissor_enabled = gl.IsEnabled(ffi::SCISSOR_TEST) != 0;
            let blend_enabled = gl.IsEnabled(ffi::BLEND) != 0;
            gl.GetIntegerv(ffi::CURRENT_PROGRAM, &mut program);
            gl.GetIntegerv(ffi::ACTIVE_TEXTURE, &mut active_tex);
            gl.ActiveTexture(ffi::TEXTURE0);
            gl.GetIntegerv(ffi::TEXTURE_BINDING_2D, &mut tex_2d);
            gl.GetIntegerv(ffi::ARRAY_BUFFER_BINDING, &mut array_buf);
            Self {
                fbo,
                viewport,
                scissor_enabled,
                blend_enabled,
                program,
                active_tex,
                tex_2d,
                array_buf,
            }
        }
    }

    unsafe fn restore(&self, gl: &Gles2) {
        unsafe {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, self.fbo as GLuint);
            gl.Viewport(self.viewport[0], self.viewport[1], self.viewport[2], self.viewport[3]);
            if self.scissor_enabled {
                gl.Enable(ffi::SCISSOR_TEST);
            } else {
                gl.Disable(ffi::SCISSOR_TEST);
            }
            if self.blend_enabled {
                gl.Enable(ffi::BLEND);
            } else {
                gl.Disable(ffi::BLEND);
            }
            gl.UseProgram(self.program as GLuint);
            gl.ActiveTexture(ffi::TEXTURE0);
            gl.BindTexture(ffi::TEXTURE_2D, self.tex_2d as GLuint);
            gl.ActiveTexture(self.active_tex as ffi::types::GLenum);
            gl.BindBuffer(ffi::ARRAY_BUFFER, self.array_buf as GLuint);
        }
    }
}

/// Pyramid of downsampled textures (`levels[0]` is `W/2 × H/2`,
/// `levels[passes - 1]` is `W/2^passes × H/2^passes`), plus an optional
/// full-resolution `sharp` scratch buffer allocated only when needed (`Live`
/// blur or multi-layer `Backdrop` fallback).
struct Workshop {
    sharp: Option<GlesTexture>,
    levels: Vec<GlesTexture>,
    size: Size<i32, Physical>,
    /// How `sharp` is turned relative to the output.
    transform: Transform,
}

impl Workshop {
    fn new(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        transform: Transform,
        passes: i32,
        allocate_sharp: bool,
    ) -> Result<Self> {
        let sharp =
            allocate_sharp.then(|| target(renderer, transform.transform_size(size))).transpose()?;
        let mut levels = Vec::with_capacity(passes as usize);
        for i in 1..=passes {
            let level_size = Size::from(((size.w >> i).max(1), (size.h >> i).max(1)));
            levels.push(target(renderer, level_size)?);
        }
        Ok(Self { sharp, levels, size, transform })
    }

    fn fits(&self, size: Size<i32, Physical>, transform: Transform, passes: i32) -> bool {
        self.size == size && self.transform == transform && self.levels.len() == passes as usize
    }

    fn half(&self) -> &GlesTexture {
        &self.levels[0]
    }

    fn ensure_sharp(&mut self, renderer: &mut GlesRenderer) -> Result<&mut GlesTexture> {
        if self.sharp.is_none() {
            let size = self.transform.transform_size(self.size);
            self.sharp = Some(target(renderer, size)?);
        }
        Ok(self.sharp.as_mut().expect("sharp initialized"))
    }

    /// Runs all Dual Kawase shrink passes (`src -> levels[0] -> ... -> last`)
    /// and intermediate grow passes (`last -> ... -> levels[0]`) inside an
    /// active GLES context with zero intermediate flushes or sync fences.
    ///
    /// Caller must save and restore GL state around this call.
    #[allow(clippy::too_many_arguments)]
    unsafe fn run_passes_in_context(
        &self,
        gl: &Gles2,
        kawase: &KawasePipeline,
        src_tex: GLuint,
        src_size: Size<i32, Buffer>,
        first_transform: Transform,
        first_bg: [f32; 4],
        blur: &Blur,
    ) {
        let reach_px = 0.5 * blur.radius as f32;
        let bind_source = |tex_id: GLuint| unsafe {
            gl.BindTexture(ffi::TEXTURE_2D, tex_id);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MIN_FILTER, ffi::LINEAR as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_MAG_FILTER, ffi::LINEAR as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_S, ffi::CLAMP_TO_EDGE as i32);
            gl.TexParameteri(ffi::TEXTURE_2D, ffi::TEXTURE_WRAP_T, ffi::CLAMP_TO_EDGE as i32);
        };
        let bind_target = |tex: &GlesTexture| unsafe {
            gl.FramebufferTexture2D(
                ffi::FRAMEBUFFER,
                ffi::COLOR_ATTACHMENT0,
                ffi::TEXTURE_2D,
                tex.tex_id(),
                0,
            );
            gl.Viewport(0, 0, tex.size().w, tex.size().h);
        };

        unsafe {
            gl.BindFramebuffer(ffi::FRAMEBUFFER, kawase.fbo);
            gl.Disable(ffi::SCISSOR_TEST);
            gl.Disable(ffi::BLEND);
            gl.ActiveTexture(ffi::TEXTURE0);
            gl.BindBuffer(ffi::ARRAY_BUFFER, kawase.vbo);

            // Shrink passes: src -> levels[0], levels[0] -> levels[1], ...
            gl.UseProgram(kawase.shrink_prog);
            gl.Uniform1i(kawase.shrink_tex, 0);
            let pos = kawase.shrink_pos as GLuint;
            gl.EnableVertexAttribArray(pos);
            gl.VertexAttribPointer(pos, 2, ffi::FLOAT, ffi::FALSE, 0, std::ptr::null());
            if gl.VertexAttribDivisor.is_loaded() {
                gl.VertexAttribDivisor(pos, 0);
            }

            let mut cur_tex = src_tex;
            let mut cur_size = src_size;
            for (idx, dst) in self.levels.iter().enumerate() {
                let (ab, c) = if idx == 0 {
                    uv_transform(first_transform)
                } else {
                    uv_transform(Transform::Normal)
                };
                let bg = if idx == 0 { first_bg } else { [0.0; 4] };
                bind_target(dst);
                bind_source(cur_tex);
                gl.Uniform4f(kawase.shrink_uv_ab, ab[0], ab[1], ab[2], ab[3]);
                gl.Uniform2f(kawase.shrink_uv_c, c[0], c[1]);
                gl.Uniform2f(
                    kawase.shrink_reach,
                    reach_px / cur_size.w as f32,
                    reach_px / cur_size.h as f32,
                );
                gl.Uniform2f(kawase.shrink_inset, 0.5 / cur_size.w as f32, 0.5 / cur_size.h as f32);
                gl.Uniform4f(kawase.shrink_bg, bg[0], bg[1], bg[2], bg[3]);
                gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
                cur_tex = dst.tex_id();
                cur_size = dst.size();
            }
            gl.DisableVertexAttribArray(pos);

            // Intermediate grow passes: levels[last] -> ... -> levels[0].
            // The final grow pass (levels[0] -> full res) is fused into draw().
            if self.levels.len() > 1 {
                gl.UseProgram(kawase.grow_prog);
                gl.Uniform1i(kawase.grow_tex, 0);
                let (ab, c) = uv_transform(Transform::Normal);
                gl.Uniform4f(kawase.grow_uv_ab, ab[0], ab[1], ab[2], ab[3]);
                gl.Uniform2f(kawase.grow_uv_c, c[0], c[1]);
                let pos = kawase.grow_pos as GLuint;
                gl.EnableVertexAttribArray(pos);
                gl.VertexAttribPointer(pos, 2, ffi::FLOAT, ffi::FALSE, 0, std::ptr::null());
                if gl.VertexAttribDivisor.is_loaded() {
                    gl.VertexAttribDivisor(pos, 0);
                }

                for idx in (1..self.levels.len()).rev() {
                    let from = &self.levels[idx];
                    let to = &self.levels[idx - 1];
                    let from_size = from.size();
                    bind_target(to);
                    bind_source(from.tex_id());
                    gl.Uniform2f(
                        kawase.grow_reach,
                        reach_px / from_size.w as f32,
                        reach_px / from_size.h as f32,
                    );
                    gl.Uniform2f(
                        kawase.grow_inset,
                        0.5 / from_size.w as f32,
                        0.5 / from_size.h as f32,
                    );
                    gl.DrawArrays(ffi::TRIANGLE_STRIP, 0, 4);
                }
                gl.DisableVertexAttribArray(pos);
            }

            // Detach texture from scratch FBO so textures can be freed cleanly.
            gl.FramebufferTexture2D(
                ffi::FRAMEBUFFER,
                ffi::COLOR_ATTACHMENT0,
                ffi::TEXTURE_2D,
                0,
                0,
            );
        }
    }
}

/// Blurs what is below it, inside a rounded rectangle.
pub struct Live {
    pub id: Id,
    /// Changes with the settings; what lies below is watched anyway.
    pub commit: CommitCounter,
    pub shaders: Shaders,
    pub blur: Blur,
    pub rect: Rectangle<i32, Physical>,
    pub radius: f32,
    pub alpha: f32,
    /// Draws what was blurred, instead of just showing it.
    pub material: Option<Worn>,
    /// Times it, if anybody wants to know.
    pub probe: Option<Probe>,
}

impl Live {
    fn capture(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        dst: Rectangle<i32, Physical>,
        slot: &mut Option<Workshop>,
    ) -> Result<()> {
        let (transform, area) = (frame.transformation(), frame.output_size());
        let passes = self.blur.passes;
        if !slot
            .as_ref()
            .is_some_and(|shop| shop.fits(dst.size, transform, passes) && shop.sharp.is_some())
        {
            // Free the old ones first.
            *slot = None;
            *slot =
                Some(Workshop::new(frame.renderer().as_mut(), dst.size, transform, passes, true)?);
        }
        let Some(shop) = slot else { return Ok(()) };
        let below = transform.transform_rect_in(dst, &area);
        let kawase = &self.shaders.kawase;
        let can_inline_blit =
            frame.with_context(|gl| gl.BlitFramebuffer.is_loaded()).unwrap_or(false);
        if can_inline_blit {
            let sharp = shop.sharp.as_ref().expect("sharp allocated for Live");
            let sharp_id = sharp.tex_id();
            let sharp_size = sharp.size();
            let first_transform = shop.transform.invert();
            let probe = self.probe.as_ref();
            frame
                .with_context(|gl| unsafe {
                    let saved = SavedGlState::save(gl);
                    let start = probe.and_then(|p| p.blurring(gl));
                    gl.Disable(ffi::SCISSOR_TEST);
                    gl.BindFramebuffer(ffi::READ_FRAMEBUFFER, saved.fbo as GLuint);
                    gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER, kawase.fbo);
                    gl.FramebufferTexture2D(
                        ffi::DRAW_FRAMEBUFFER,
                        ffi::COLOR_ATTACHMENT0,
                        ffi::TEXTURE_2D,
                        sharp_id,
                        0,
                    );
                    gl.BlitFramebuffer(
                        below.loc.x,
                        below.loc.y,
                        below.loc.x + below.size.w,
                        below.loc.y + below.size.h,
                        0,
                        0,
                        sharp_size.w,
                        sharp_size.h,
                        ffi::COLOR_BUFFER_BIT,
                        ffi::NEAREST,
                    );
                    shop.run_passes_in_context(
                        gl,
                        kawase,
                        sharp_id,
                        sharp_size,
                        first_transform,
                        [0.0; 4],
                        &self.blur,
                    );
                    if let Some(probe) = probe {
                        probe.blurred(gl, start);
                    }
                    saved.restore(gl);
                })
                .map_err(|e| anyhow!("blur: {e}"))?;
            return Ok(());
        }

        // GLES 2.0 fallback without glBlitFramebuffer.
        let probe = self.probe.as_ref();
        let start = probe.and_then(|p| frame.with_context(|gl| p.blurring(gl)).ok()?);
        {
            let raw = shop.sharp.as_mut().expect("sharp allocated for Live");
            let whole = Rectangle::from_size((raw.size().w, raw.size().h).into());
            let mut raw = frame.renderer().as_mut().bind(raw).map_err(|e| anyhow!("bind: {e}"))?;
            let _sync = frame
                .blit_to(&mut raw, below, whole, TextureFilter::Nearest)
                .map_err(|e| anyhow!("copy: {e}"))?;
        }
        let sharp = shop.sharp.as_ref().expect("sharp allocated for Live");
        let sharp_id = sharp.tex_id();
        let sharp_size = sharp.size();
        let first_transform = shop.transform.invert();
        frame
            .with_context(|gl| unsafe {
                let saved = SavedGlState::save(gl);
                shop.run_passes_in_context(
                    gl,
                    kawase,
                    sharp_id,
                    sharp_size,
                    first_transform,
                    [0.0; 4],
                    &self.blur,
                );
                if let Some(probe) = probe {
                    probe.blurred(gl, start);
                }
                saved.restore(gl);
            })
            .map_err(|e| anyhow!("blur: {e}"))
    }
}

impl Element for Live {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    /// Its own pixels, so that a cropped part knows where it belongs.
    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size((self.rect.size.w as f64, self.rect.size.h as f64).into())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.rect
    }
    fn alpha(&self) -> f32 {
        self.alpha
    }
    fn is_framebuffer_effect(&self) -> bool {
        true
    }
}

impl RenderElement<GlesRenderer> for Live {
    fn capture_framebuffer(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        _src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        cache: &UserDataMap,
    ) -> Result<(), GlesError> {
        let slot = cache.get_or_insert(|| RefCell::new(None::<Workshop>));
        let mut slot = slot.borrow_mut();
        // Without blur is better than without a picture.
        if let Err(e) = self.capture(frame, dst, &mut slot) {
            tracing::warn!("blur: {e:#}");
            *slot = None;
        }
        Ok(())
    }

    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let slot = cache.and_then(|c| c.get::<RefCell<Option<Workshop>>>());
        let Some(slot) = slot.map(|s| s.borrow()) else {
            return Ok(());
        };
        let Some(shop) = &*slot else { return Ok(()) };
        let half = shop.half();
        let whole = Rectangle::from_size(half.size().to_f64());
        let at = Point::from((src.loc.x.round() as i32, src.loc.y.round() as i32));
        let window = Rectangle::from_size(self.rect.size);
        let part = Rectangle::new(at, dst.size);
        let uniforms = grow_rounding_uniforms(half, whole, part, window, self.radius, self.blur);
        let (program, uniforms) = last_step(&self.shaders, self.material.as_ref(), &uniforms);
        frame.render_texture_from_to(
            half,
            whole,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            Some(program),
            &uniforms,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// A blurred wallpaper cutout for one window, fusing the final Kawase grow pass
/// directly with rounded-corner clipping while sampling `Backdrop::half_texture`.
pub struct BackdropPicture {
    pub id: Id,
    pub commit: CommitCounter,
    pub shaders: Shaders,
    pub texture: GlesTexture,
    pub src: Rectangle<f64, Buffer>,
    pub dst: Rectangle<i32, Physical>,
    pub window: Rectangle<i32, Physical>,
    pub radius: f32,
    pub alpha: f32,
    pub blur: Blur,
    pub material: Option<Worn>,
}

impl Element for BackdropPicture {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.alpha < 1.0 {
            return OpaqueRegions::default();
        }
        let r = self.radius.ceil() as i32;
        let mut body = self.window;
        body.loc.y += r;
        body.size.h = (body.size.h - 2 * r).max(0);
        body.loc -= self.dst.loc;
        let own = Rectangle::from_size(self.dst.size);
        match own.intersection(body) {
            Some(region) if !region.is_empty() => OpaqueRegions::from_slice(&[region]),
            _ => OpaqueRegions::default(),
        }
    }
    fn alpha(&self) -> f32 {
        self.alpha
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for BackdropPicture {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let uniforms = grow_rounding_uniforms(
            &self.texture,
            self.src,
            self.dst,
            self.window,
            self.radius,
            self.blur,
        );
        let (program, uniforms) = last_step(&self.shaders, self.material.as_ref(), &uniforms);
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            Some(program),
            &uniforms,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

/// Optional direct input texture for single full-output SHM wallpapers,
/// allowing `Backdrop::update` to bypass rendering a full-resolution `sharp` copy.
pub struct DirectWallpaper<'a> {
    pub texture: &'a GlesTexture,
    pub has_alpha: bool,
}

fn update_workshop(
    shop: &mut Workshop,
    renderer: &mut GlesRenderer,
    shaders: &Shaders,
    elements: &[OutputElement],
    direct: Option<DirectWallpaper<'_>>,
    key: &Key,
    probe: Option<&Probe>,
) -> Result<()> {
    let kawase = &shaders.kawase;
    if let Some(wallpaper) = direct {
        let tex_id = wallpaper.texture.tex_id();
        let tex_size = wallpaper.texture.size();
        let bg = [
            key.background.r(),
            key.background.g(),
            key.background.b(),
            if wallpaper.has_alpha { 1.0 } else { 0.0 },
        ];
        renderer
            .with_context(|gl| unsafe {
                let saved = SavedGlState::save(gl);
                let start = probe.and_then(|p| p.blurring(gl));
                shop.run_passes_in_context(
                    gl,
                    kawase,
                    tex_id,
                    tex_size,
                    Transform::Normal,
                    bg,
                    &key.blur,
                );
                if let Some(probe) = probe {
                    probe.blurred(gl, start);
                }
                saved.restore(gl);
            })
            .map_err(|e| anyhow!("blur: {e}"))?;
        return Ok(());
    }

    let start = probe.and_then(|p| renderer.with_context(|gl| p.blurring(gl)).ok()?);
    let (sharp_id, sharp_size) = {
        let sharp = shop.ensure_sharp(renderer)?;
        {
            let mut framebuffer = renderer.bind(sharp).map_err(|e| anyhow!("bind: {e}"))?;
            OutputDamageTracker::new(key.size, key.scale, Transform::Normal)
                .render_output(renderer, &mut framebuffer, 0, elements, key.background)
                .map_err(|e| anyhow!("draw: {e}"))?;
        }
        (sharp.tex_id(), sharp.size())
    };
    renderer
        .with_context(|gl| unsafe {
            let saved = SavedGlState::save(gl);
            shop.run_passes_in_context(
                gl,
                kawase,
                sharp_id,
                sharp_size,
                Transform::Normal,
                [0.0; 4],
                &key.blur,
            );
            if let Some(probe) = probe {
                probe.blurred(gl, start);
            }
            saved.restore(gl);
        })
        .map_err(|e| anyhow!("blur: {e}"))
}

impl Backdrop {
    /// Brings an output's blurred copy up to date. `elements` are what lies
    /// behind its windows.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        slot: &mut Option<Self>,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        elements: &[OutputElement],
        direct: Option<DirectWallpaper<'_>>,
        size: Size<i32, Physical>,
        scale: f64,
        blur: Blur,
        background: Color32F,
        probe: Option<&Probe>,
    ) -> Result<()> {
        let key = Key { size, scale, blur, background };
        if let Some(old) = slot.as_mut().filter(|old| old.key == key) {
            if matches!(old.changes.damage_output(1, elements), Ok((None, _))) {
                return Ok(());
            }
            update_workshop(&mut old.workshop, renderer, shaders, elements, direct, &key, probe)?;
            old.commit.increment();
            return Ok(());
        }
        // Free old textures before allocating a new pyramid.
        let mut commit = slot.as_ref().map(|old| old.commit).unwrap_or_default();
        *slot = None;
        let mut workshop = Workshop::new(
            renderer,
            key.size,
            Transform::Normal,
            key.blur.passes,
            direct.is_none(),
        )?;
        update_workshop(&mut workshop, renderer, shaders, elements, direct, &key, probe)?;
        let mut changes = OutputDamageTracker::new(size, scale, Transform::Normal);
        let _ = changes.damage_output(1, elements);
        // Must differ from the old one's, or windows would keep showing that.
        commit.increment();
        *slot = Some(Self { key, changes, workshop, commit });
        Ok(())
    }
}
