// A thick pane of clear glass with a round rim, which bends what is behind it
// and catches the light.

// Each can be set in config.kdl: material "glass" { values { bend 0.4; }; }
const float BEND = 1.1;     // how far, as a part of the rim; 0 is flat
const float EDGE = 1.0;     // more keeps the bending closer to the edge, less spreads it
const float RIM = 36.0;     // how wide, in pixels at scale 1
const float FRINGE = 0.15;  // how much colors are bent differently
const float SHINE = 0.7;    // how bright the edge is
const float TINT = 0.05;    // -1 is black, 1 is white
const float COLOR = 1.15;   // 1 leaves it as it is, 0 is grey

vec3 material(vec2 p) {
    float rim = min(RIM * scale, 0.5 * min(window.x, window.y));
    // Turns gradually around corners, or there would be a crease. How far it
    // is to the edge is measured as it is, to be as strong there as elsewhere.
    vec2 out_there = outward(p, max(radius, rim));
    float t = clamp(1.0 - edge(p, radius) / rim, 0.0, 1.0);
    // A quarter of a circle: flat inside, steep at the edge.
    float slope = pow(1.0 - sqrt(1.0 - t * t), EDGE);

    vec2 shift = -out_there * slope * rim * BEND;
    vec3 c = behind(p + shift);
    if (FRINGE > 0.0 && slope > 0.01) {
        c.r = behind(p + shift * (1.0 - FRINGE)).r;
        c.b = behind(p + shift * (1.0 + FRINGE)).b;
    }
    c = mix(vec3(dot(c, vec3(0.2126, 0.7152, 0.0722))), c, COLOR);
    c = mix(c, vec3(step(0.0, TINT)), abs(TINT));

    // Light from above, which also leaves below. Corners are between that and
    // the sides, never the brightest.
    vec2 light = vec2(0.0, -1.0);
    float facing = dot(outward(p, radius), light);
    float line = 1.0 - smoothstep(0.5 * scale, 2.0 * scale, edge(p, radius));
    c += SHINE * line * (0.5 + 0.5 * facing * facing);
    c += SHINE * 0.25 * slope * max(dot(out_there, light), 0.0);
    return c;
}
