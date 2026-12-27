#version 100
//_DEFINES_
// Changes nothing. What it costs is what any shader costs at least.
precision highp float;
uniform sampler2D tex;
varying vec2 v_coords;

void main() {
    gl_FragColor = vec4(texture2D(tex, v_coords).rgb, 1.0);
}
