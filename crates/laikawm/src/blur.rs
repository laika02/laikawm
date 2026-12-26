//! The blurred wallpaper that shows through translucent windows.
//!
//! What lies behind windows is the wallpaper and the layers on it, not other
//! windows. So one blurred copy per output will do, and it is only made
//! again when the wallpaper changes.

use anyhow::{Result, anyhow};
use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            Bind, Color32F, Frame as _, Offscreen, Renderer, Texture as _,
            damage::OutputDamageTracker,
            gles::{GlesRenderer, GlesTexProgram, GlesTexture, Uniform},
            utils::CommitCounter,
        },
    },
    utils::{Buffer, Physical, Rectangle, Size, Transform},
};
use wm_config::Blur;

use crate::{effects::Shaders, render::OutputElement};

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
    /// As large as the output.
    pub texture: GlesTexture,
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
            Transform::Normal,
            1.0,
            Some(program),
            uniforms,
        )
        .map_err(|e| anyhow!("draw: {e}"))?;
    // The next pass runs in the same context, so it need not wait for this.
    let _sync = frame.finish().map_err(|e| anyhow!("finish: {e}"))?;
    Ok(())
}

fn blurred(
    renderer: &mut GlesRenderer,
    shaders: &Shaders,
    elements: &[OutputElement],
    key: &Key,
) -> Result<GlesTexture> {
    let mut sharp = target(renderer, key.size)?;
    {
        let mut framebuffer = renderer.bind(&mut sharp).map_err(|e| anyhow!("bind: {e}"))?;
        OutputDamageTracker::new(key.size, key.scale, Transform::Normal)
            .render_output(renderer, &mut framebuffer, 0, elements, key.background)
            .map_err(|e| anyhow!("draw: {e}"))?;
    }
    // Dual Kawase: shrink by half several times, then grow back. Each step
    // mixes neighbouring pixels.
    let mut levels = vec![sharp];
    for i in 1..=key.blur.passes {
        let size = Size::from(((key.size.w >> i).max(1), (key.size.h >> i).max(1)));
        levels.push(target(renderer, size)?);
    }
    let step = |of: &GlesTexture| {
        let reach = 0.5 * key.blur.radius as f32;
        Uniform::new("reach", [reach / of.size().w as f32, reach / of.size().h as f32])
    };
    for i in 1..levels.len() {
        let (larger, smaller) = levels.split_at_mut(i);
        let (from, to) = (&larger[i - 1], &mut smaller[0]);
        let uniforms = [step(from)];
        pass(renderer, &shaders.shrink, from, to, &uniforms)?;
    }
    for i in (1..levels.len()).rev() {
        let (larger, smaller) = levels.split_at_mut(i);
        let (from, to) = (&smaller[0], &mut larger[i - 1]);
        let last = i == 1;
        let adjust = |value: f64| if last { value as f32 } else { 1.0 };
        let Blur { brightness, contrast, saturation, .. } = key.blur;
        let uniforms = [
            step(from),
            Uniform::new("adjust", [adjust(brightness), adjust(contrast), adjust(saturation)]),
        ];
        pass(renderer, &shaders.grow, from, to, &uniforms)?;
    }
    Ok(levels.swap_remove(0))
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
                return Ok(());
            }
            old.texture = blurred(renderer, shaders, elements, &key)?;
            old.commit.increment();
            return Ok(());
        }
        let texture = blurred(renderer, shaders, elements, &key)?;
        let mut changes = OutputDamageTracker::new(size, scale, Transform::Normal);
        let _ = changes.damage_output(1, elements);
        // Must differ from the old one's, or windows would keep showing that.
        let mut commit = slot.as_ref().map(|old| old.commit).unwrap_or_default();
        commit.increment();
        *slot = Some(Self { key, changes, texture, commit });
        Ok(())
    }
}
