//! Blur of what shows through translucent windows and layers.
//!
//! [`Live`] blurs whatever has been drawn below, again whenever that changes.
//! [`Backdrop`] is the cheaper alternative: one blurred copy of the wallpaper
//! per output, as if other windows were not there.

use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, BlitFrame as _, Color32F, Frame as _, FrameContext as _, Offscreen, Renderer,
            Texture as _, TextureFilter,
            damage::OutputDamageTracker,
            element::{Element, Id, RenderElement, UnderlyingStorage},
            gles::{GlesError, GlesFrame, GlesRenderer, GlesTexProgram, GlesTexture, Uniform},
            utils::CommitCounter,
        },
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
};
use wm_config::Blur;

use crate::{
    effects::{Shaders, rounding},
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

/// How long after a change of the wallpaper the next is expected, as in a
/// transition or a video. Until then, the textures to blur in are kept.
const SETTLED: Duration = Duration::from_secs(1);

pub struct Backdrop {
    key: Key,
    /// Tells whether the wallpaper changed.
    changes: OutputDamageTracker,
    /// Its result is as large as the output.
    shop: Workshop,
    changed: Instant,
    pub commit: CommitCounter,
}

fn target(renderer: &mut GlesRenderer, size: Size<i32, Physical>) -> Result<GlesTexture> {
    let size: Size<i32, Buffer> = (size.w, size.h).into();
    renderer.create_buffer(Fourcc::Abgr8888, size).map_err(|e| anyhow!("texture: {e}"))
}

/// Draws all of `from` over all of `to` with a shader.
fn pass(
    renderer: &mut GlesRenderer,
    program: &GlesTexProgram,
    from: &GlesTexture,
    to: &mut GlesTexture,
    transform: Transform,
    uniforms: &[Uniform<'_>],
) -> Result<()> {
    let size: Size<i32, Physical> = (to.size().w, to.size().h).into();
    let src = Rectangle::from_size(from.size().to_f64());
    let whole = Rectangle::from_size(size);
    let mut framebuffer = renderer.bind(to).map_err(|e| anyhow!("bind: {e}"))?;
    let mut frame = renderer
        .render(&mut framebuffer, size, Transform::Normal)
        .map_err(|e| anyhow!("frame: {e}"))?;
    frame
        .render_texture_from_to(
            from,
            src,
            whole,
            &[whole],
            &[whole],
            transform,
            1.0,
            Some(program),
            uniforms,
        )
        .map_err(|e| anyhow!("draw: {e}"))?;
    // The next pass runs in the same context, so it need not wait for this.
    let _sync = frame.finish().map_err(|e| anyhow!("finish: {e}"))?;
    Ok(())
}

/// Textures to blur in, for one size and number of passes.
struct Workshop {
    /// The original, and ever smaller copies. None while not needed.
    levels: Vec<GlesTexture>,
    result: GlesTexture,
    size: Size<i32, Physical>,
    /// How the original is turned relative to the result.
    transform: Transform,
}

impl Workshop {
    fn new(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        transform: Transform,
        passes: i32,
    ) -> Result<Self> {
        let levels = Self::levels(renderer, size, transform, passes)?;
        Ok(Self { levels, result: target(renderer, size)?, size, transform })
    }

    fn levels(
        renderer: &mut GlesRenderer,
        size: Size<i32, Physical>,
        transform: Transform,
        passes: i32,
    ) -> Result<Vec<GlesTexture>> {
        let mut levels = vec![target(renderer, transform.transform_size(size))?];
        for i in 1..=passes {
            let size = Size::from(((size.w >> i).max(1), (size.h >> i).max(1)));
            levels.push(target(renderer, size)?);
        }
        Ok(levels)
    }

    fn fits(&self, size: Size<i32, Physical>, transform: Transform, passes: i32) -> bool {
        self.size == size && self.transform == transform && self.levels.len() == passes as usize + 1
    }

    /// Dual Kawase: shrink by half several times, then grow back. Each step
    /// mixes neighbouring pixels.
    fn blur(&mut self, renderer: &mut GlesRenderer, shaders: &Shaders, blur: &Blur) -> Result<()> {
        let step = |of: &GlesTexture| {
            let reach = 0.5 * blur.radius as f32;
            Uniform::new("reach", [reach / of.size().w as f32, reach / of.size().h as f32])
        };
        let inset = |of: &GlesTexture| {
            Uniform::new("inset", [0.5 / of.size().w as f32, 0.5 / of.size().h as f32])
        };
        for i in 1..self.levels.len() {
            let (larger, smaller) = self.levels.split_at_mut(i);
            let (from, to) = (&larger[i - 1], &mut smaller[0]);
            // Frames have the inverse of what their contents need.
            let transform = if i == 1 { self.transform.invert() } else { Transform::Normal };
            let uniforms = [step(from), inset(from)];
            pass(renderer, &shaders.shrink, from, to, transform, &uniforms)?;
        }
        for i in (1..self.levels.len()).rev() {
            let (larger, smaller) = self.levels.split_at_mut(i);
            let last = i == 1;
            let (from, to) =
                (&smaller[0], if last { &mut self.result } else { &mut larger[i - 1] });
            let adjust = |value: f64| if last { value as f32 } else { 1.0 };
            let Blur { brightness, contrast, saturation, .. } = *blur;
            let uniforms = [
                step(from),
                inset(from),
                Uniform::new("adjust", [adjust(brightness), adjust(contrast), adjust(saturation)]),
            ];
            pass(renderer, &shaders.grow, from, to, Transform::Normal, &uniforms)?;
        }
        Ok(())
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
        if !slot.as_ref().is_some_and(|shop| shop.fits(dst.size, transform, passes)) {
            // Free the old ones first.
            *slot = None;
            *slot = Some(Workshop::new(frame.renderer().as_mut(), dst.size, transform, passes)?);
        }
        let Some(shop) = slot else { return Ok(()) };
        {
            let raw = &mut shop.levels[0];
            let whole = Rectangle::from_size((raw.size().w, raw.size().h).into());
            let below = transform.transform_rect_in(dst, &area);
            let bound = frame.renderer().as_mut().bind(raw);
            let mut raw = bound.map_err(|e| anyhow!("bind: {e}"))?;
            // Used in the same context, so there is no need to wait.
            let _sync = frame
                .blit_to(&mut raw, below, whole, TextureFilter::Nearest)
                .map_err(|e| anyhow!("copy: {e}"))?;
        }
        shop.blur(frame.renderer().as_mut(), &self.shaders, &self.blur)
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
        let probe = self.probe.as_ref();
        let start = probe.and_then(|p| frame.with_context(|gl| p.blurring(gl)).ok()?);
        // Without blur is better than without a picture.
        if let Err(e) = self.capture(frame, dst, &mut slot) {
            tracing::warn!("blur: {e:#}");
            *slot = None;
        }
        if let Some(probe) = probe {
            frame.with_context(|gl| probe.blurred(gl, start))?;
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
        let Some(slot) = slot.map(|s| s.borrow()) else { return Ok(()) };
        let Some(shop) = &*slot else { return Ok(()) };
        let size = shop.result.size().to_f64();
        let whole = Rectangle::from_size(size);
        let at = Point::from((src.loc.x.round() as i32, src.loc.y.round() as i32));
        let window = Rectangle::from_size(self.rect.size);
        let part = Rectangle::new(at, dst.size);
        frame.render_texture_from_to(
            &shop.result,
            whole,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            self.alpha,
            Some(&self.shaders.surface),
            &rounding(size, whole, part, window, self.radius),
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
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
        size: Size<i32, Physical>,
        scale: f64,
        blur: Blur,
        background: Color32F,
    ) -> Result<()> {
        let key = Key { size, scale, blur, background };
        if let Some(old) = slot.as_mut().filter(|old| old.key == key) {
            if matches!(old.changes.damage_output(1, elements), Ok((None, _))) {
                if old.changed.elapsed() > SETTLED {
                    old.shop.levels.clear();
                }
                return Ok(());
            }
            old.commit.increment();
            return old.refresh(renderer, shaders, elements);
        }
        // Must differ from the old one's, or windows would keep showing that.
        let mut commit = slot.as_ref().map(|old| old.commit).unwrap_or_default();
        commit.increment();
        // Free the old ones first.
        *slot = None;
        let shop = Workshop::new(renderer, size, Transform::Normal, blur.passes)?;
        let mut changes = OutputDamageTracker::new(size, scale, Transform::Normal);
        let _ = changes.damage_output(1, elements);
        let new = slot.insert(Self { key, changes, shop, changed: Instant::now(), commit });
        new.refresh(renderer, shaders, elements)
    }

    pub fn texture(&self) -> &GlesTexture {
        &self.shop.result
    }

    fn refresh(
        &mut self,
        renderer: &mut GlesRenderer,
        shaders: &Shaders,
        elements: &[OutputElement],
    ) -> Result<()> {
        let Key { size, scale, blur, background } = self.key;
        let shop = &mut self.shop;
        self.changed = Instant::now();
        if shop.levels.is_empty() {
            shop.levels = Workshop::levels(renderer, size, shop.transform, blur.passes)?;
        }
        {
            let sharp = &mut shop.levels[0];
            let mut framebuffer = renderer.bind(sharp).map_err(|e| anyhow!("bind: {e}"))?;
            OutputDamageTracker::new(size, scale, Transform::Normal)
                .render_output(renderer, &mut framebuffer, 0, elements, background)
                .map_err(|e| anyhow!("draw: {e}"))?;
        }
        shop.blur(renderer, shaders, &blur)
    }
}
