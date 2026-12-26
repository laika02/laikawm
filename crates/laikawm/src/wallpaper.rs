//! Ping-pong SHM texture ring for animated full-frame wallpaper layers.
//!
//! Smithay's default `import_shm_buffer` caches a single `GLuint` per surface
//! and updates it with `glTexSubImage2D` inside the frame draw path. During
//! 4K 60 fps transitions (such as `awww`), that both contends with in-flight
//! GPU reads on the same texture BO and puts a ~32 MB CPU upload directly on
//! the post-VBlank critical path.
//!
//! For eligible full-frame `Layer::Background` SHM surfaces, [`WallpaperRing`]
//! rotates across up to 3 `GlesTexture` slots to reduce contention with
//! in-flight GPU reads, lets `State::preupload_wallpapers` perform the upload
//! off the post-VBlank critical path while a flip is already pending, and
//! reclaims the 2 spare slots after the wallpaper settles so idle VRAM usage
//! stays identical to a single texture.

use std::time::{Duration, Instant};

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            BufferType, Texture as _, buffer_type,
            element::{Element, Id, Kind, RenderElement, UnderlyingStorage},
            gles::{
                GlesError, GlesFrame, GlesRenderer, GlesTexture,
                ffi::{self, types::GLuint},
            },
            utils::{CommitCounter, OpaqueRegions, with_renderer_surface_state},
        },
    },
    desktop::{LayerSurface, PopupManager, layer_map_for_output},
    reexports::wayland_server::{
        Resource as _, backend::ObjectId, protocol::wl_shm::Format as ShmFormat,
        protocol::wl_surface::WlSurface,
    },
    utils::{Buffer, Logical, Physical, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
    wayland::{
        compositor::{TraversalAction, with_surface_tree_downward},
        shell::wlr_layer::Layer,
        shm::with_buffer_contents,
    },
};

use crate::state::State;

/// Drop the 2 spare ring slots once a wallpaper has been static this long.
const SPARE_RECLAIM: Duration = Duration::from_secs(2);

const RING_SLOTS: usize = 3;

#[derive(Default)]
pub struct WallpaperRing {
    surface_id: Option<ObjectId>,
    surface_commit: Option<CommitCounter>,
    element_commit: CommitCounter,
    slots: [Option<GlesTexture>; RING_SLOTS],
    active: usize,
    size: Size<i32, Buffer>,
    format: Option<Fourcc>,
    has_alpha: bool,
    last_upload: Option<Instant>,
}

/// Render element backed by the active slot of a [`WallpaperRing`].
#[derive(Clone)]
pub struct WallpaperElement {
    pub id: Id,
    pub commit: CommitCounter,
    pub texture: GlesTexture,
    pub has_alpha: bool,
    pub geometry: Rectangle<i32, Physical>,
    opaque: Vec<Rectangle<i32, Physical>>,
}

impl Element for WallpaperElement {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        Rectangle::from_size(self.texture.size().to_f64())
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.geometry
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        OpaqueRegions::from_slice(&self.opaque)
    }
    fn alpha(&self) -> f32 {
        1.0
    }
    fn kind(&self) -> Kind {
        Kind::Unspecified
    }
}

impl RenderElement<GlesRenderer> for WallpaperElement {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            Transform::Normal,
            1.0,
            None,
            &[],
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

fn shm_gl_format(
    format: ShmFormat,
) -> Option<(Fourcc, ffi::types::GLenum, ffi::types::GLenum, bool)> {
    match format {
        ShmFormat::Argb8888 => Some((Fourcc::Argb8888, ffi::BGRA_EXT, ffi::BGRA_EXT, true)),
        ShmFormat::Xrgb8888 => Some((Fourcc::Xrgb8888, ffi::BGRA_EXT, ffi::BGRA_EXT, false)),
        ShmFormat::Abgr8888 => Some((Fourcc::Abgr8888, ffi::RGBA, ffi::RGBA, true)),
        ShmFormat::Xbgr8888 => Some((Fourcc::Xbgr8888, ffi::RGBA, ffi::RGBA, false)),
        _ => None,
    }
}

fn has_no_subsurfaces(surface: &WlSurface) -> bool {
    let mut count = 0usize;
    with_surface_tree_downward(
        surface,
        (),
        |_, _, ()| {
            count += 1;
            if count > 1 { TraversalAction::SkipChildren } else { TraversalAction::DoChildren(()) }
        },
        |_, _, ()| {},
        |_, _, ()| true,
    );
    count == 1
}

/// Synchronized texture snapshot returned by [`WallpaperRing::sync`].
pub struct SyncedWallpaper {
    pub texture: GlesTexture,
    pub has_alpha: bool,
    pub commit: CommitCounter,
    pub opaque_logical: Option<Vec<Rectangle<i32, Logical>>>,
}

impl WallpaperRing {
    pub fn clear(&mut self) {
        self.surface_id = None;
        self.surface_commit = None;
        self.slots = [None, None, None];
        self.active = 0;
        self.format = None;
        self.last_upload = None;
    }

    /// Uploads the committed SHM buffer into the next slot or reuses the
    /// texture already uploaded for this commit.
    ///
    /// Returns `None` if the surface should use Smithay's general render path
    /// (non-SHM buffer, subsurfaces, transform, viewporter crop, or partial
    /// buffer damage).
    pub fn sync(
        &mut self,
        renderer: &mut GlesRenderer,
        surface: &WlSurface,
    ) -> Option<SyncedWallpaper> {
        // Smithay draws layer popups separately from the surface tree.
        if !has_no_subsurfaces(surface)
            || PopupManager::popups_for_surface(surface).next().is_some()
        {
            return None;
        }
        let sid = surface.id();
        with_renderer_surface_state(surface, |st| {
            if st.buffer_transform() != Transform::Normal {
                return None;
            }
            let buf = st.buffer()?;
            if !matches!(buffer_type(buf), Some(BufferType::Shm)) {
                return None;
            }
            let buf_scale = st.buffer_scale().max(1) as f64;
            let commit = st.current_commit();
            let same_surface = self.surface_id.as_ref() == Some(&sid);

            // Fast path: this commit was already uploaded (e.g. by preupload).
            if same_surface
                && self.surface_commit == Some(commit)
                && let Some(tex) = self.slots[self.active].clone()
            {
                if self.last_upload.is_some_and(|t| t.elapsed() >= SPARE_RECLAIM) {
                    for i in 0..RING_SLOTS {
                        if i != self.active {
                            self.slots[i] = None;
                        }
                    }
                }
                return Some(SyncedWallpaper {
                    texture: tex,
                    has_alpha: self.has_alpha,
                    commit: self.element_commit,
                    opaque_logical: st.opaque_regions().map(|r| r.to_vec()),
                });
            }

            let damage = if same_surface {
                st.damage_since(self.surface_commit)
            } else {
                Default::default()
            };
            let view = st.view();
            let opaque_logical = st.opaque_regions().map(|r| r.to_vec());

            with_buffer_contents(buf, |ptr, len, data| {
                let (fourcc, internal_format, read_format, has_alpha) = shm_gl_format(data.format)?;
                let (w, h, stride, offset) = (data.width, data.height, data.stride, data.offset);
                let row_bytes = w.checked_mul(4)?;
                if w <= 0 || h <= 0 || stride < row_bytes || stride % 4 != 0 || offset < 0 {
                    return None;
                }
                let needed = (h as usize - 1)
                    .checked_mul(stride as usize)?
                    .checked_add(offset as usize)?
                    .checked_add(row_bytes as usize)?;
                if needed > len {
                    return None;
                }
                // Only handle uncropped viewporter sources (full buffer).
                if let Some(view) = view {
                    let full_w = w as f64 / buf_scale;
                    let full_h = h as f64 / buf_scale;
                    if view.src.loc.x != 0.0
                        || view.src.loc.y != 0.0
                        || view.src.size.w != full_w
                        || view.src.size.h != full_h
                    {
                        return None;
                    }
                }
                // Partial damage cannot safely rotate to an older ring slot.
                let full_rect = Rectangle::from_size((w, h).into());
                if same_surface
                    && self.surface_commit.is_some()
                    && !damage.is_empty()
                    && !damage.iter().any(|r| r.contains_rect(full_rect))
                {
                    return None;
                }

                let size: Size<i32, Buffer> = (w, h).into();
                let same_spec = same_surface && self.size == size && self.format == Some(fourcc);
                let next_idx = if same_spec {
                    (self.active + 1) % RING_SLOTS
                } else {
                    self.slots = [None, None, None];
                    0
                };

                // SAFETY: `ptr` + `offset` covers `needed <= len` bytes inside
                // the live SHM pool mapping guarded by `with_buffer_contents`.
                let src_ptr = unsafe { ptr.offset(offset as isize) };
                let needs_row_len = stride != w * 4;
                let existing_id = self.slots[next_idx].as_ref().map(|t| t.tex_id());
                let uploaded = renderer.with_context(|gl| unsafe {
                    let mut prev_active = 0;
                    let mut prev_tex = 0;
                    gl.GetIntegerv(ffi::ACTIVE_TEXTURE, &mut prev_active);
                    gl.ActiveTexture(ffi::TEXTURE0);
                    gl.GetIntegerv(ffi::TEXTURE_BINDING_2D, &mut prev_tex);
                    if needs_row_len {
                        gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, stride / 4);
                    }
                    let new_tex = if let Some(tex_id) = existing_id {
                        gl.BindTexture(ffi::TEXTURE_2D, tex_id);
                        gl.TexSubImage2D(
                            ffi::TEXTURE_2D,
                            0,
                            0,
                            0,
                            w,
                            h,
                            read_format,
                            ffi::UNSIGNED_BYTE,
                            src_ptr.cast(),
                        );
                        None
                    } else {
                        let mut tex: GLuint = 0;
                        gl.GenTextures(1, &mut tex);
                        gl.BindTexture(ffi::TEXTURE_2D, tex);
                        gl.TexParameteri(
                            ffi::TEXTURE_2D,
                            ffi::TEXTURE_WRAP_S,
                            ffi::CLAMP_TO_EDGE as i32,
                        );
                        gl.TexParameteri(
                            ffi::TEXTURE_2D,
                            ffi::TEXTURE_WRAP_T,
                            ffi::CLAMP_TO_EDGE as i32,
                        );
                        gl.TexParameteri(
                            ffi::TEXTURE_2D,
                            ffi::TEXTURE_MIN_FILTER,
                            ffi::LINEAR as i32,
                        );
                        gl.TexParameteri(
                            ffi::TEXTURE_2D,
                            ffi::TEXTURE_MAG_FILTER,
                            ffi::LINEAR as i32,
                        );
                        gl.TexImage2D(
                            ffi::TEXTURE_2D,
                            0,
                            internal_format as i32,
                            w,
                            h,
                            0,
                            read_format,
                            ffi::UNSIGNED_BYTE,
                            src_ptr.cast(),
                        );
                        Some(tex)
                    };
                    if needs_row_len {
                        gl.PixelStorei(ffi::UNPACK_ROW_LENGTH, 0);
                    }
                    gl.BindTexture(ffi::TEXTURE_2D, prev_tex as GLuint);
                    gl.ActiveTexture(prev_active as ffi::types::GLenum);
                    new_tex
                });
                let new_tex = uploaded.ok()?;
                if let Some(tex) = new_tex {
                    // SAFETY: `tex` was just allocated and populated in `renderer`'s context.
                    let gles_tex = unsafe {
                        GlesTexture::from_raw(
                            renderer,
                            Some(internal_format),
                            !has_alpha,
                            tex,
                            size,
                        )
                    };
                    self.slots[next_idx] = Some(gles_tex);
                }

                self.surface_id = Some(sid);
                self.surface_commit = Some(commit);
                self.element_commit.increment();
                self.active = next_idx;
                self.size = size;
                self.format = Some(fourcc);
                self.has_alpha = has_alpha;
                self.last_upload = Some(Instant::now());

                let texture = self.slots[next_idx].as_ref()?.clone();
                Some(SyncedWallpaper {
                    texture,
                    has_alpha,
                    commit: self.element_commit,
                    opaque_logical,
                })
            })
            .ok()
            .flatten()
        })
        .flatten()
    }
}

/// Builds a [`WallpaperElement`] for a `Layer::Background` layer if eligible.
pub fn wallpaper_element(
    ring: &mut WallpaperRing,
    renderer: &mut GlesRenderer,
    layer: &LayerSurface,
    geometry: Rectangle<i32, Logical>,
    scale: Scale<f64>,
) -> Option<WallpaperElement> {
    if layer.layer() != Layer::Background {
        return None;
    }
    let surface = layer.wl_surface();
    let synced = ring.sync(renderer, surface)?;
    let at = geometry.loc.to_physical_precise_round(scale);
    let size = geometry.size.to_physical_precise_round(scale);
    let phys_geom = Rectangle::new(at, size);
    let own = Rectangle::from_size(size);
    let opaque = if !synced.has_alpha {
        vec![own]
    } else if let Some(regions) = synced.opaque_logical {
        regions
            .into_iter()
            .filter_map(|r| r.to_physical_precise_round(scale).intersection(own))
            .filter(|r| !r.is_empty())
            .collect()
    } else {
        Vec::new()
    };
    Some(WallpaperElement {
        id: Id::from_wayland_resource(surface).namespaced(2),
        commit: synced.commit,
        texture: synced.texture,
        has_alpha: synced.has_alpha,
        geometry: phys_geom,
        opaque,
    })
}

impl State {
    /// Pre-uploads committed `Layer::Background` SHM wallpapers for outputs
    /// that already have a frame in flight (native flipping / nested redraw
    /// queued), shifting the ~32 MB 4K SHM upload off the post-VBlank critical
    /// path.
    pub fn preupload_wallpapers(&mut self) {
        if self.lock.is_active() || !self.backend.is_showing() {
            return;
        }
        let pending = self.backend.outputs_pending_preupload(&self.screens);
        if pending.is_empty() {
            return;
        }
        for output_id in pending {
            let Some(screen) = self.screens.iter().find(|s| s.id == output_id) else {
                continue;
            };
            let surface = {
                let map = layer_map_for_output(&screen.output);
                let mut bg_layers = map.layers_on(Layer::Background);
                let Some(layer) = bg_layers.next() else {
                    continue;
                };
                // Only optimize the single-wallpaper case.
                if bg_layers.next().is_some() {
                    continue;
                }
                layer.wl_surface().clone()
            };
            let ring = self.wallpapers.entry(output_id).or_default();
            let renderer = self.backend.renderer();
            if ring.sync(renderer, &surface).is_none() {
                ring.clear();
            }
        }
    }
}
