// Frosted glass: the blur with a tint, a little more color and a fine grain,
// which also hides the steps in soft gradients.

// Each can be set in config.kdl: material "frosted" { values { tint 0.2; }; }
const float TINT = 0.06;    // -1 is black, 1 is white
const float COLOR = 1.25;   // 1 leaves it as it is, 0 is grey
const float GRAIN = 0.03;   // how strong
const float RIM = 0.10;     // how much brighter the outermost pixel is

vec3 material(vec2 p) {
    vec3 c = behind(p);
    c = mix(vec3(dot(c, vec3(0.2126, 0.7152, 0.0722))), c, COLOR);
    c = mix(c, vec3(step(0.0, TINT)), abs(TINT));
    c += (grain(floor(p / scale)) - 0.5) * GRAIN;
    c += RIM * (1.0 - smoothstep(0.0, 1.5 * scale, edge(p, radius)));
    return c;
}
