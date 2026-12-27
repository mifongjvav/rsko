// rsko custom terminal shader example (Shadertoy-style mainImage).
// Available uniforms: iResolution (vec3), iTime (float), iFrame (int).
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 uv = (fragCoord - 0.5 * iResolution.xy) / iResolution.y;
    float t = iTime * 0.8;
    float v = sin(uv.x * 8.0 + t)
            + sin(uv.y * 10.0 - t * 1.3)
            + sin((uv.x + uv.y) * 6.0 + t * 0.7)
            + sin(length(uv) * 14.0 - t * 2.0);
    vec3 col = 0.5 + 0.5 * cos(vec3(0.0, 2.1, 4.2) + v * 1.2);
    fragColor = vec4(col, 1.0);
}
