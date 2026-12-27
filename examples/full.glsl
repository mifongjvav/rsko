// rsko custom terminal shader example (full GLSL 450 fragment shader).
// Demonstrates: own #version/main, default-block uniforms (u_time,
// u_resolution), structs, arrays, loops, matrices, switch and an output var.
#version 450 core

uniform float u_time;
uniform vec2 u_resolution;
layout(location = 0) out vec4 fragColor;

struct Ripple {
    vec2 center;
    float phase;
};

float wave(float x) {
    return 0.5 + 0.5 * sin(x);
}

void main() {
    vec2 uv = (gl_FragCoord.xy - 0.5 * u_resolution) / u_resolution.y;
    float t = u_time * 0.55;
    Ripple ripples[3] = Ripple[3](
        Ripple(vec2(0.0, 0.0), 0.0),
        Ripple(vec2(0.35, -0.25), 1.7),
        Ripple(vec2(-0.4, 0.3), 3.1)
    );
    float acc = 0.0;
    for (int i = 0; i < 3; i++) {
        float d = length(uv - ripples[i].center);
        float wobble = sin(d * 14.0 - t * 2.2 + ripples[i].phase);
        acc += wobble / (1.0 + 6.0 * d);
    }
    vec2 p = mat2(0.8, -0.6, 0.6, 0.8) * uv;
    float bands = wave(p.x * 5.0 + acc * 3.0 + t) * wave(p.y * 6.0 - t * 0.7);
    vec3 col;
    switch (int(mod(floor((uv.x + uv.y) * 4.0 + t), 3.0))) {
        case 0: col = mix(vec3(0.08, 0.12, 0.28), vec3(0.20, 0.72, 0.95), bands); break;
        case 1: col = mix(vec3(0.18, 0.05, 0.22), vec3(0.95, 0.42, 0.65), bands); break;
        default: col = mix(vec3(0.05, 0.16, 0.14), vec3(0.45, 0.95, 0.62), bands); break;
    }
    col += 0.08 * acc;
    fragColor = vec4(col, 1.0);
}
