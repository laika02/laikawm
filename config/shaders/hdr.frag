#version 100
//_DEFINES_
// For a display in HDR (PQ, BT.2020): converts the desktop, which is sRGB, and
// draws a test picture over it. laikawm uses it for `hdr.try`; elsewhere it only
// looks pale.
precision highp float;
uniform sampler2D tex;
varying vec2 v_coords;

const float WHITE = 200.0;   // how bright the desktop's white is, in cd/m2
const float PICTURE = 1.0;   // 1 to show the test picture

const mat3 FROM_709 = mat3(0.627404, 0.069097, 0.016391,
                           0.329283, 0.919540, 0.088013,
                           0.043313, 0.011362, 0.895595);
const mat3 FROM_P3 = mat3(0.753833, 0.045744, -0.001210,
                          0.198597, 0.941777, 0.017602,
                          0.047570, 0.012479, 0.983609);

// From cd/m2 to what the display expects (SMPTE ST 2084).
vec3 pq(vec3 light) {
    vec3 y = pow(clamp(light / 10000.0, 0.0, 1.0), vec3(0.1593017578125));
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), vec3(78.84375));
}

vec3 picture(vec2 at) {
    if (at.y < 0.4) {
        // 100 to 600 cd/m2, then 800 and 1000.
        float bar = floor(at.x * 8.0);
        if (fract(at.x * 8.0) > 0.94) return vec3(0.0);
        return pq(vec3(bar < 6.0 ? 100.0 * (bar + 1.0) : 200.0 * (bar - 2.0)));
    }
    if (at.y > 0.45 && at.y < 0.8) {
        // Red, green, blue: as far as sRGB goes, and beside it as P3 does.
        float pair = floor(at.x * 3.0);
        float side = fract(at.x * 3.0);
        if (side > 0.97) return vec3(0.0);
        vec3 color = vec3(pair == 0.0, pair == 1.0, pair == 2.0) * 200.0;
        return pq(side < 0.485 ? FROM_709 * color : FROM_P3 * color);
    }
    // Black to 100 cd/m2, in steps too small to see if there are 10 bits.
    if (at.y > 0.85) return vec3(at.x * 0.508078);
    return vec3(0.0);
}

void main() {
    vec2 at = (v_coords - vec2(0.15, 0.25)) / vec2(0.7, 0.5);
    if (PICTURE > 0.5 && all(greaterThan(at, vec2(0.0))) && all(lessThan(at, vec2(1.0)))) {
        gl_FragColor = vec4(picture(at), 1.0);
        return;
    }
    vec3 light = pow(texture2D(tex, v_coords).rgb, vec3(2.2)) * WHITE;
    gl_FragColor = vec4(pq(FROM_709 * light), 1.0);
}
