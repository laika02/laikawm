#version 100
//_DEFINES_
// A curved tube: scanlines that drift down, a phosphor mask, a soft glow, and a
// faint band of light that rolls over it all.
precision highp float;
uniform sampler2D tex;
uniform vec2 size;    // of the output, in pixels
uniform float scale;  // of the output
uniform float time;   // in seconds
varying vec2 v_coords;

// Each can be set in config.kdl: screen-shader { values { lines 0.5; }; }
const float LINES = 0.7;    // how dark they get, 0 to 1
const float APART = 6.0;    // from one to the next, in pixels at scale 1
const float DRIFT = 0.7;    // lines in a second
const float CURVE = 0.025;  // 0 is flat
const float MASK = 0.12;    // how much colors are split
const float GLOW = 0.175;   // how strong
const float BAND = 0.12;    // how bright
const float ROUND = 7.0;    // seconds until the band is back

vec3 look(vec2 at) {
    vec3 c = texture2D(tex, at).rgb;
    // Work in light rather than in numbers, near enough.
    return c * c;
}

void main() {
    vec2 p = v_coords * 2.0 - 1.0;
    p *= 1.0 + CURVE * p.yx * p.yx;
    vec2 at = p * 0.5 + 0.5;

    // Outside of the tube, with a soft edge of a pixel or two.
    vec2 inside = (1.0 - abs(p)) * size * 0.5;
    float edge = clamp(min(inside.x, inside.y) + 0.5, 0.0, 1.0);

    vec3 light = look(at);
    if (GLOW > 0.0) {
        vec2 r = scale / size;
        vec2 x = vec2(r.x * 2.5, 0.0);
        vec2 y = vec2(0.0, r.y * 2.5);
        vec2 d = r * 4.25;
        vec2 e = vec2(d.x, -d.y);
        vec3 near = look(at + x) + look(at - x) + look(at + y) + look(at - y);
        vec3 far = look(at + d) + look(at - d) + look(at + e) + look(at - e);
        light += GLOW * (near * 0.17 + far * 0.08);
    }

    float line = 0.5 + 0.5 * cos((at.y * size.y / (APART * scale) - fract(time * DRIFT)) * 6.2831853);
    float bright = clamp(max(light.r, max(light.g, light.b)), 0.0, 1.0);
    light *= 1.0 - LINES * (1.0 - 0.35 * bright) * line;

    float column = mod(floor(at.x * size.x / scale), 3.0);
    vec3 mask = vec3(1.0 - MASK);
    if (column < 0.5) mask.r = 1.0 + MASK;
    else if (column < 1.5) mask.g = 1.0 + MASK;
    else mask.b = 1.0 + MASK;
    light *= mask;

    // From above the screen to below it, brightest at its lower end.
    float band = fract(time / ROUND) * 1.4 - at.y;
    light *= 1.0 + BAND * (1.0 - smoothstep(0.0, 0.35, band)) * smoothstep(-0.03, 0.0, band);

    light *= (1.0 + 0.5 * LINES) * (1.0 - 0.06 * dot(p, p));
    gl_FragColor = vec4(sqrt(clamp(light, 0.0, 1.0)) * edge, 1.0);
}
