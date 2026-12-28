//! Rounded corners, dimming and shadows, as GLES shaders.

use std::{ffi::CStr, rc::Rc};

use smithay::{
    backend::renderer::{
        Texture,
        element::{
            Element, Id, Kind, RenderElement, UnderlyingStorage,
            surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture},
            utils::{CropRenderElement, RescaleRenderElement},
        },
        gles::{
            GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, GlesTexture,
            Uniform, UniformName, UniformType,
            element::PixelShaderElement,
            ffi::{
                self, Gles2,
                types::{GLint, GLuint},
            },
        },
        utils::{CommitCounter, DamageSet, OpaqueRegions},
    },
    utils::{Buffer, Physical, Point, Rectangle, Scale, Size, Transform, user_data::UserDataMap},
};
use wm_config::Color;
use wm_core::Rect;

/// Coverage of a rounded rectangle, one pixel soft at the edge.
const ROUNDED: &str = "
float rounded(vec2 at, vec2 size, float radius) {
    vec2 q = abs(at - size * 0.5) - size * 0.5 + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}
";

const SURFACE: &str = "
uniform float alpha;
varying vec2 v_coords;
uniform vec2 tex_size;
uniform vec4 src;
uniform vec4 dst;
uniform vec2 window;
uniform float radius;

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
    vec2 at = (v_coords * tex_size - src.xy) / src.zw * dst.zw + dst.xy;
    float inside = clamp(0.5 - rounded(at, window, radius), 0.0, 1.0);
    gl_FragColor = color * alpha * inside;
}
";

/// A ring if `width` is positive, else a shadow reaching `margin` outwards.
const FRAME: &str = "
precision highp float;
uniform vec2 size;
uniform float alpha;
varying vec2 v_coords;
uniform vec4 color;
uniform float radius;
uniform float width;
uniform float margin;
uniform float scale;

void main() {
    // `size` is in logical pixels, everything else in physical ones.
    vec2 pixels = size * scale;
    vec2 at = v_coords * pixels - margin;
    float d = rounded(at, pixels - 2.0 * margin, radius);
    float cover;
    if (width > 0.0) {
        cover = clamp(0.5 - d, 0.0, 1.0) * clamp(0.5 + d + width, 0.0, 1.0);
    } else {
        float far = clamp(1.0 - d / margin, 0.0, 1.0);
        // Nothing under the window itself: it may be translucent.
        cover = far * far * clamp(d + 0.5, 0.0, 1.0);
    }
    gl_FragColor = vec4(color.rgb * color.a, color.a) * cover * alpha;
}
";

const KAWASE_VERT: &str = "#version 100
attribute vec2 pos;
uniform vec4 uv_ab;
uniform vec2 uv_c;
varying vec2 v_coords;

void main() {
    vec2 uv = pos * 0.5 + 0.5;
    v_coords = vec2(uv_ab.x * uv.x + uv_ab.y * uv.y, uv_ab.z * uv.x + uv_ab.w * uv.y) + uv_c;
    gl_Position = vec4(pos, 0.0, 1.0);
}
";

const KAWASE_SHRINK_FRAG: &str = "#version 100
precision highp float;
uniform sampler2D tex;
uniform vec2 reach;
uniform vec2 inset;
uniform vec4 bg;
varying vec2 v_coords;

vec4 at(vec2 where) {
    // Textures repeat; what is at one edge must not show at the other.
    vec4 c = texture2D(tex, clamp(where, inset, 1.0 - inset));
    return vec4(c.rgb + bg.rgb * (bg.a * (1.0 - c.a)), 1.0);
}

void main() {
    vec4 sum = at(v_coords) * 4.0;
    sum += at(v_coords - reach);
    sum += at(v_coords + reach);
    sum += at(v_coords + vec2(reach.x, -reach.y));
    sum += at(v_coords - vec2(reach.x, -reach.y));
    gl_FragColor = sum / 8.0;
}
";

const KAWASE_GROW_FRAG: &str = "#version 100
precision highp float;
uniform sampler2D tex;
uniform vec2 reach;
uniform vec2 inset;
varying vec2 v_coords;

vec4 at(vec2 where) {
    // Textures repeat; what is at one edge must not show at the other.
    return texture2D(tex, clamp(where, inset, 1.0 - inset));
}

void main() {
    vec4 sum = at(v_coords + vec2(-reach.x * 2.0, 0.0));
    sum += at(v_coords + vec2(-reach.x, reach.y)) * 2.0;
    sum += at(v_coords + vec2(0.0, reach.y * 2.0));
    sum += at(v_coords + vec2(reach.x, reach.y)) * 2.0;
    sum += at(v_coords + vec2(reach.x * 2.0, 0.0));
    sum += at(v_coords + vec2(reach.x, -reach.y)) * 2.0;
    sum += at(v_coords + vec2(0.0, -reach.y * 2.0));
    sum += at(v_coords + vec2(-reach.x, -reach.y)) * 2.0;
    gl_FragColor = vec4(clamp(sum.rgb / 12.0, 0.0, 1.0), 1.0);
}
";

const GROW_SURFACE: &str = "
uniform float alpha;
varying vec2 v_coords;
uniform vec2 tex_size;
uniform vec4 src;
uniform vec4 dst;
uniform vec2 window;
uniform float radius;
uniform vec2 reach;
uniform vec2 inset;
uniform vec3 adjust;

vec4 at(vec2 where) {
    // Textures repeat; what is at one edge must not show at the other.
    return texture2D(tex, clamp(where, inset, 1.0 - inset));
}

void main() {
    vec4 sum = at(v_coords + vec2(-reach.x * 2.0, 0.0));
    sum += at(v_coords + vec2(-reach.x, reach.y)) * 2.0;
    sum += at(v_coords + vec2(0.0, reach.y * 2.0));
    sum += at(v_coords + vec2(reach.x, reach.y)) * 2.0;
    sum += at(v_coords + vec2(reach.x * 2.0, 0.0));
    sum += at(v_coords + vec2(reach.x, -reach.y)) * 2.0;
    sum += at(v_coords + vec2(0.0, -reach.y * 2.0));
    sum += at(v_coords + vec2(-reach.x, -reach.y)) * 2.0;
    vec3 color = sum.rgb / 12.0 * adjust.x;
    color = (color - 0.5) * adjust.y + 0.5;
    color = mix(vec3(dot(color, vec3(0.2126, 0.7152, 0.0722))), color, adjust.z);
    vec2 pos = (v_coords * tex_size - src.xy) / src.zw * dst.zw + dst.xy;
    float inside = clamp(0.5 - rounded(pos, window, radius), 0.0, 1.0);
    // Nothing is behind the wallpaper.
    gl_FragColor = vec4(clamp(color, 0.0, 1.0), 1.0) * alpha * inside;
}
";

/// What materials may use. The numbers are pixels of the window, from its upper
/// left corner.
const MATERIAL_HEAD: &str = "
uniform float alpha;
varying vec2 v_coords;
uniform vec2 tex_size;
uniform vec4 src;
uniform vec4 dst;
uniform vec2 window;
uniform float radius;
uniform vec2 reach;
uniform vec2 inset;
uniform vec3 adjust;
uniform float scale;

vec3 blurred(vec2 where) {
    // Textures repeat; what is at one edge must not show at the other.
    return texture2D(tex, clamp(where, inset, 1.0 - inset)).rgb;
}

vec3 behind(vec2 p) {
    vec2 at = ((p - dst.xy) / dst.zw * src.zw + src.xy) / tex_size;
    vec3 sum = blurred(at + vec2(-reach.x * 2.0, 0.0));
    sum += blurred(at + vec2(-reach.x, reach.y)) * 2.0;
    sum += blurred(at + vec2(0.0, reach.y * 2.0));
    sum += blurred(at + vec2(reach.x, reach.y)) * 2.0;
    sum += blurred(at + vec2(reach.x * 2.0, 0.0));
    sum += blurred(at + vec2(reach.x, -reach.y)) * 2.0;
    sum += blurred(at + vec2(0.0, -reach.y * 2.0));
    sum += blurred(at + vec2(-reach.x, -reach.y)) * 2.0;
    vec3 color = sum / 12.0 * adjust.x;
    color = (color - 0.5) * adjust.y + 0.5;
    color = mix(vec3(dot(color, vec3(0.2126, 0.7152, 0.0722))), color, adjust.z);
    return clamp(color, 0.0, 1.0);
}

float edge(vec2 p, float corner) {
    return -rounded(p, window, corner);
}

vec2 outward(vec2 p, float corner) {
    vec2 from = p - window * 0.5;
    vec2 q = abs(from) - window * 0.5 + corner;
    vec2 way = q.x > 0.0 && q.y > 0.0 ? normalize(q) : (q.x > q.y ? vec2(1.0, 0.0) : vec2(0.0, 1.0));
    return way * vec2(from.x < 0.0 ? -1.0 : 1.0, from.y < 0.0 ? -1.0 : 1.0);
}

float grain(vec2 p) {
    vec3 q = fract(vec3(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}
";

const MATERIAL_MAIN: &str = "
void main() {
    vec2 p = (v_coords * tex_size - src.xy) / src.zw * dst.zw + dst.xy;
    float inside = clamp(0.5 - rounded(p, window, radius), 0.0, 1.0);
    gl_FragColor = vec4(clamp(material(p), 0.0, 1.0), 1.0) * alpha * inside;
}
";

/// The whole shader around a material's function.
pub fn material_source(function: &str) -> String {
    // Mistakes are reported with the lines of its own file.
    textured(&format!("{MATERIAL_HEAD}\n#line 1\n{function}\n{MATERIAL_MAIN}"))
}

fn textured(body: &str) -> String {
    format!(
        "#version 100\n//_DEFINES_\n#if defined(EXTERNAL)\n\
         #extension GL_OES_EGL_image_external : require\n#endif\nprecision highp float;\n\
         #if defined(EXTERNAL)\nuniform samplerExternalOES tex;\n#else\n\
         uniform sampler2D tex;\n#endif\n{ROUNDED}{body}"
    )
}

/// Dedicated GLES2 state for running all Dual Kawase shrink and intermediate
/// grow passes inside a single GL command batch (zero intermediate flushes).
pub struct KawasePipeline {
    pub fbo: GLuint,
    pub vbo: GLuint,
    pub shrink_prog: GLuint,
    pub shrink_pos: GLint,
    pub shrink_uv_ab: GLint,
    pub shrink_uv_c: GLint,
    pub shrink_tex: GLint,
    pub shrink_reach: GLint,
    pub shrink_inset: GLint,
    pub shrink_bg: GLint,
    pub grow_prog: GLuint,
    pub grow_pos: GLint,
    pub grow_uv_ab: GLint,
    pub grow_uv_c: GLint,
    pub grow_tex: GLint,
    pub grow_reach: GLint,
    pub grow_inset: GLint,
}

fn compile_gl_shader(gl: &Gles2, kind: ffi::types::GLenum, src: &str) -> Result<GLuint, GlesError> {
    // SAFETY: valid GL context via `with_context`.
    unsafe {
        let shader = gl.CreateShader(kind);
        if shader == 0 {
            return Err(GlesError::CreateShaderObject);
        }
        let ptr = src.as_ptr().cast();
        let len = src.len() as GLint;
        gl.ShaderSource(shader, 1, &ptr, &len);
        gl.CompileShader(shader);
        let mut status = 0;
        gl.GetShaderiv(shader, ffi::COMPILE_STATUS, &mut status);
        if status == 0 {
            gl.DeleteShader(shader);
            return Err(GlesError::ShaderCompileError);
        }
        Ok(shader)
    }
}

fn link_gl_program(gl: &Gles2, vert_src: &str, frag_src: &str) -> Result<GLuint, GlesError> {
    let vert = compile_gl_shader(gl, ffi::VERTEX_SHADER, vert_src)?;
    let frag = match compile_gl_shader(gl, ffi::FRAGMENT_SHADER, frag_src) {
        Ok(f) => f,
        Err(e) => {
            unsafe { gl.DeleteShader(vert) };
            return Err(e);
        }
    };
    unsafe {
        let prog = gl.CreateProgram();
        gl.AttachShader(prog, vert);
        gl.AttachShader(prog, frag);
        gl.LinkProgram(prog);
        gl.DetachShader(prog, vert);
        gl.DetachShader(prog, frag);
        gl.DeleteShader(vert);
        gl.DeleteShader(frag);
        let mut status = 0;
        gl.GetProgramiv(prog, ffi::LINK_STATUS, &mut status);
        if status == 0 {
            gl.DeleteProgram(prog);
            return Err(GlesError::ProgramLinkError);
        }
        Ok(prog)
    }
}

impl KawasePipeline {
    fn new(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        renderer.with_context(|gl| {
            let shrink_prog = link_gl_program(gl, KAWASE_VERT, KAWASE_SHRINK_FRAG)?;
            let grow_prog = match link_gl_program(gl, KAWASE_VERT, KAWASE_GROW_FRAG) {
                Ok(p) => p,
                Err(e) => {
                    unsafe { gl.DeleteProgram(shrink_prog) };
                    return Err(e);
                }
            };
            let loc =
                |prog: GLuint, name: &CStr| unsafe { gl.GetUniformLocation(prog, name.as_ptr()) };
            let attr =
                |prog: GLuint, name: &CStr| unsafe { gl.GetAttribLocation(prog, name.as_ptr()) };
            let mut fbo = 0;
            let mut vbo = 0;
            let mut prev_vbo = 0;
            const QUAD: [f32; 8] = [-1.0, -1.0, 1.0, -1.0, -1.0, 1.0, 1.0, 1.0];
            unsafe {
                gl.GenFramebuffers(1, &mut fbo);
                gl.GenBuffers(1, &mut vbo);
                gl.GetIntegerv(ffi::ARRAY_BUFFER_BINDING, &mut prev_vbo);
                gl.BindBuffer(ffi::ARRAY_BUFFER, vbo);
                gl.BufferData(
                    ffi::ARRAY_BUFFER,
                    std::mem::size_of_val(&QUAD) as ffi::types::GLsizeiptr,
                    QUAD.as_ptr().cast(),
                    ffi::STATIC_DRAW,
                );
                gl.BindBuffer(ffi::ARRAY_BUFFER, prev_vbo as GLuint);
            }
            Ok(Self {
                fbo,
                vbo,
                shrink_prog,
                shrink_pos: attr(shrink_prog, c"pos"),
                shrink_uv_ab: loc(shrink_prog, c"uv_ab"),
                shrink_uv_c: loc(shrink_prog, c"uv_c"),
                shrink_tex: loc(shrink_prog, c"tex"),
                shrink_reach: loc(shrink_prog, c"reach"),
                shrink_inset: loc(shrink_prog, c"inset"),
                shrink_bg: loc(shrink_prog, c"bg"),
                grow_prog,
                grow_pos: attr(grow_prog, c"pos"),
                grow_uv_ab: loc(grow_prog, c"uv_ab"),
                grow_uv_c: loc(grow_prog, c"uv_c"),
                grow_tex: loc(grow_prog, c"tex"),
                grow_reach: loc(grow_prog, c"reach"),
                grow_inset: loc(grow_prog, c"inset"),
            })
        })?
    }
}

#[derive(Clone)]
pub struct Shaders {
    pub kawase: Rc<KawasePipeline>,
    pub grow_surface: GlesTexProgram,
    pub surface: GlesTexProgram,
    frame: GlesPixelProgram,
}

impl Shaders {
    pub fn new(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let name = UniformName::new;
        let kawase = Rc::new(KawasePipeline::new(renderer)?);
        let grow_surface = renderer.compile_custom_texture_shader(
            textured(GROW_SURFACE),
            &[
                name("tex_size", UniformType::_2f),
                name("src", UniformType::_4f),
                name("dst", UniformType::_4f),
                name("window", UniformType::_2f),
                name("radius", UniformType::_1f),
                name("reach", UniformType::_2f),
                name("inset", UniformType::_2f),
                name("adjust", UniformType::_3f),
            ],
        )?;
        let surface = renderer.compile_custom_texture_shader(
            textured(SURFACE),
            &[
                name("tex_size", UniformType::_2f),
                name("src", UniformType::_4f),
                name("dst", UniformType::_4f),
                name("window", UniformType::_2f),
                name("radius", UniformType::_1f),
            ],
        )?;
        let frame = renderer.compile_custom_pixel_shader(
            FRAME.replacen("void main", &format!("{ROUNDED}\nvoid main"), 1),
            &[
                name("color", UniformType::_4f),
                name("radius", UniformType::_1f),
                name("width", UniformType::_1f),
                name("margin", UniformType::_1f),
                name("scale", UniformType::_1f),
            ],
        )?;
        Ok(Self { kawase, grow_surface, surface, frame })
    }
}

/// `Frame::draw` with this width fills the whole rectangle.
pub const FILL: f32 = 1e5;

/// A border ring, fill or shadow that keeps its identity between frames, so that
/// damage tracking can tell when it changes.
#[derive(Default)]
pub struct Frame {
    element: Option<PixelShaderElement>,
    drawn: Option<([f32; 4], f32, f32, f32, f32)>,
}

impl Frame {
    /// `inner` is the rounded rectangle; a shadow extends `margin` beyond it.
    /// Lengths other than `inner` are in physical pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        shaders: &Shaders,
        inner: Rect,
        corner: Point<i32, smithay::utils::Logical>,
        color: Color,
        radius: f32,
        width: f32,
        margin: i32,
        scale: f64,
    ) -> PixelShaderElement {
        let at = Point::from((inner.x - margin, inner.y - margin)) - corner;
        let area = Rectangle::new(at, (inner.w + 2 * margin, inner.h + 2 * margin).into());
        let key = (color, radius, width, margin as f32 * scale as f32, scale as f32);
        let uniforms = || {
            vec![
                Uniform::new("color", key.0),
                Uniform::new("radius", key.1),
                Uniform::new("width", key.2),
                Uniform::new("margin", key.3),
                Uniform::new("scale", key.4),
            ]
        };
        let element = self.element.get_or_insert_with(|| {
            let program = shaders.frame.clone();
            PixelShaderElement::new(program, area, None, 1.0, uniforms(), Kind::Unspecified)
        });
        element.resize(area, None);
        if self.drawn.replace(key) != Some(key) {
            element.update_uniforms(uniforms());
        }
        element.clone()
    }
}

/// A surface, stretched while its window is animated, and cut to its tile.
pub type Content =
    CropRenderElement<RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>;

/// A window's surface with rounded corners.
pub struct Styled {
    inner: Content,
    program: GlesTexProgram,
    texture: Size<f64, Buffer>,
    /// The window's content on this output.
    window: Rectangle<i32, Physical>,
    scale: Scale<f64>,
    radius: f32,
}

impl Styled {
    /// Gives the element back if it cannot or need not be styled.
    #[allow(clippy::result_large_err)]
    pub fn new(
        element: RescaleRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
        texture: Option<Size<f64, Buffer>>,
        shaders: Option<&Shaders>,
        window: Rectangle<i32, Physical>,
        scale: Scale<f64>,
        radius: f32,
    ) -> Option<Result<Self, Content>> {
        let plain = element.transform() == Transform::Normal;
        let inner = CropRenderElement::from_element(element, scale, window)?;
        Some(match (shaders, texture) {
            (Some(shaders), Some(texture)) if plain && radius > 0.0 => {
                let program = shaders.surface.clone();
                Ok(Self { inner, program, texture, window, scale, radius })
            }
            _ => Err(inner),
        })
    }
}

/// What the surface shader needs to know to cut `window` out of a texture of
/// which `src` is shown at `dst`.
pub fn rounding(
    texture: Size<f64, Buffer>,
    src: Rectangle<f64, Buffer>,
    dst: Rectangle<i32, Physical>,
    window: Rectangle<i32, Physical>,
    radius: f32,
) -> [Uniform<'static>; 5] {
    let at = dst.loc - window.loc;
    let f = |v: f64| v as f32;
    [
        Uniform::new("tex_size", [f(texture.w), f(texture.h)]),
        Uniform::new("src", [f(src.loc.x), f(src.loc.y), f(src.size.w), f(src.size.h)]),
        Uniform::new("dst", [at.x as f32, at.y as f32, dst.size.w as f32, dst.size.h as f32]),
        Uniform::new("window", [window.size.w as f32, window.size.h as f32]),
        Uniform::new("radius", radius),
    ]
}

/// The size of the texture behind an element, if it has one.
pub fn texture_size(
    element: &WaylandSurfaceRenderElement<GlesRenderer>,
) -> Option<Size<f64, Buffer>> {
    match element.texture() {
        WaylandSurfaceTexture::Texture(texture) => Some(texture.size().to_f64()),
        WaylandSurfaceTexture::SolidColor(_) => None,
    }
}

/// Part of a texture, cut to a rounded window.
pub struct Picture {
    pub id: Id,
    pub commit: CommitCounter,
    pub program: Shaders,
    pub texture: GlesTexture,
    pub src: Rectangle<f64, Buffer>,
    pub dst: Rectangle<i32, Physical>,
    pub transform: Transform,
    pub window: Rectangle<i32, Physical>,
    pub radius: f32,
    pub alpha: f32,
    /// True when the underlying texture is fully opaque (such as the blurred
    /// wallpaper backdrop), allowing occlusion of elements beneath it.
    pub opaque: bool,
}

impl Element for Picture {
    fn id(&self) -> &Id {
        &self.id
    }
    fn current_commit(&self) -> CommitCounter {
        self.commit
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.src
    }
    fn transform(&self) -> Transform {
        self.transform
    }
    fn geometry(&self, _scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.dst
    }
    fn opaque_regions(&self, _scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if !self.opaque || self.alpha < 1.0 {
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

impl RenderElement<GlesRenderer> for Picture {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        _cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        let size = self.texture.size().to_f64();
        let uniforms = rounding(size, self.src, self.dst, self.window, self.radius);
        let program = Some(&self.program.surface);
        let (transform, alpha) = (self.transform, self.alpha);
        frame.render_texture_from_to(
            &self.texture,
            src,
            dst,
            damage,
            opaque_regions,
            transform,
            alpha,
            program,
            &uniforms,
        )
    }

    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}

impl Element for Styled {
    fn id(&self) -> &Id {
        self.inner.id()
    }
    fn current_commit(&self) -> CommitCounter {
        self.inner.current_commit()
    }
    fn location(&self, scale: Scale<f64>) -> Point<i32, Physical> {
        self.inner.location(scale)
    }
    fn src(&self) -> Rectangle<f64, Buffer> {
        self.inner.src()
    }
    fn transform(&self) -> Transform {
        self.inner.transform()
    }
    fn geometry(&self, scale: Scale<f64>) -> Rectangle<i32, Physical> {
        self.inner.geometry(scale)
    }
    fn damage_since(
        &self,
        scale: Scale<f64>,
        commit: Option<CommitCounter>,
    ) -> DamageSet<i32, Physical> {
        self.inner.damage_since(scale, commit)
    }
    fn opaque_regions(&self, scale: Scale<f64>) -> OpaqueRegions<i32, Physical> {
        if self.radius == 0.0 {
            return self.inner.opaque_regions(scale);
        }
        // Leave out the rows with corners; the rest is as opaque as before.
        let r = self.radius.ceil() as i32;
        let own = self.inner.geometry(scale);
        let mut body = self.window;
        body.loc.y += r;
        body.size.h = (body.size.h - 2 * r).max(0);
        body.loc -= own.loc;
        let regions = self.inner.opaque_regions(scale);
        regions.iter().filter_map(|region| region.intersection(body)).collect()
    }
    fn alpha(&self) -> f32 {
        self.inner.alpha()
    }
    fn kind(&self) -> Kind {
        self.inner.kind()
    }
}

impl RenderElement<GlesRenderer> for Styled {
    fn draw(
        &self,
        frame: &mut GlesFrame<'_, '_>,
        src: Rectangle<f64, Buffer>,
        dst: Rectangle<i32, Physical>,
        damage: &[Rectangle<i32, Physical>],
        opaque_regions: &[Rectangle<i32, Physical>],
        cache: Option<&UserDataMap>,
    ) -> Result<(), GlesError> {
        // Where the texture lies in the window follows from this element's
        // own geometry; `src` and `dst` may have been cut or moved since.
        let (own_src, own_dst) = (self.inner.src(), self.inner.geometry(self.scale));
        let uniforms = rounding(self.texture, own_src, own_dst, self.window, self.radius);
        frame.override_default_tex_program(self.program.clone(), uniforms.to_vec());
        let result = self.inner.draw(frame, src, dst, damage, opaque_regions, cache);
        frame.clear_tex_program_override();
        result
    }

    // Never handed to the display directly: it would skip the shader.
    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
