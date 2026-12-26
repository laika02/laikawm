//! Rounded corners, dimming and shadows, as GLES shaders.

use smithay::{
    backend::renderer::{
        Texture,
        element::{
            Element, Id, Kind, RenderElement, UnderlyingStorage,
            surface::{WaylandSurfaceRenderElement, WaylandSurfaceTexture},
            utils::CropRenderElement,
        },
        gles::{
            GlesError, GlesFrame, GlesPixelProgram, GlesRenderer, GlesTexProgram, Uniform,
            UniformName, UniformType, element::PixelShaderElement,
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

#[derive(Clone)]
pub struct Shaders {
    surface: GlesTexProgram,
    frame: GlesPixelProgram,
}

impl Shaders {
    pub fn new(renderer: &mut GlesRenderer) -> Result<Self, GlesError> {
        let name = UniformName::new;
        let surface = format!(
            "#version 100\n//_DEFINES_\n#if defined(EXTERNAL)\n\
             #extension GL_OES_EGL_image_external : require\n#endif\nprecision highp float;\n\
             #if defined(EXTERNAL)\nuniform samplerExternalOES tex;\n#else\n\
             uniform sampler2D tex;\n#endif\n{ROUNDED}{SURFACE}"
        );
        let surface = renderer.compile_custom_texture_shader(
            surface,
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
        Ok(Self { surface, frame })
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

/// A window's surface with rounded corners.
pub struct Styled {
    inner: CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>,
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
        element: WaylandSurfaceRenderElement<GlesRenderer>,
        shaders: Option<&Shaders>,
        window: Rectangle<i32, Physical>,
        scale: Scale<f64>,
        radius: f32,
    ) -> Option<Result<Self, CropRenderElement<WaylandSurfaceRenderElement<GlesRenderer>>>> {
        let texture = match element.texture() {
            WaylandSurfaceTexture::Texture(texture) => Some(texture.size().to_f64()),
            WaylandSurfaceTexture::SolidColor(_) => None,
        };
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
        let at = own_dst.loc - self.window.loc;
        let f = |v: f64| v as f32;
        let uniforms = vec![
            Uniform::new("tex_size", [f(self.texture.w), f(self.texture.h)]),
            Uniform::new(
                "src",
                [f(own_src.loc.x), f(own_src.loc.y), f(own_src.size.w), f(own_src.size.h)],
            ),
            Uniform::new(
                "dst",
                [at.x as f32, at.y as f32, own_dst.size.w as f32, own_dst.size.h as f32],
            ),
            Uniform::new("window", [self.window.size.w as f32, self.window.size.h as f32]),
            Uniform::new("radius", self.radius),
        ];
        frame.override_default_tex_program(self.program.clone(), uniforms);
        let result = self.inner.draw(frame, src, dst, damage, opaque_regions, cache);
        frame.clear_tex_program_override();
        result
    }

    // Never handed to the display directly: it would skip the shader.
    fn underlying_storage(&self, _renderer: &mut GlesRenderer) -> Option<UnderlyingStorage<'_>> {
        None
    }
}
