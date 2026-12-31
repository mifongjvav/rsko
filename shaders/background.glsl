// Built-in default rsko background (static; no time dependency so idle
// frames can stop redrawing). Dark One Half Dark gradient with soft glows.
void mainImage(out vec4 fragColor, in vec2 fragCoord) {
    vec2 res = iResolution.xy;
    vec2 uv = fragCoord / res;
    vec2 p = (fragCoord - 0.5 * res) / max(res.y, 1.0);

    vec3 col = mix(vec3(0.105, 0.120, 0.150), vec3(0.155, 0.170, 0.205), uv.y);
    float g1 = exp(-4.5 * length(p - vec2(-0.55, 0.35)));
    float g2 = exp(-5.0 * length(p - vec2(0.55, -0.25)));
    float g3 = exp(-3.0 * length(p - vec2(0.05, 0.05)));
    col += vec3(0.16, 0.34, 0.50) * g1 * 0.65;
    col += vec3(0.42, 0.20, 0.48) * g2 * 0.55;
    col += vec3(0.20, 0.30, 0.22) * g3 * 0.30;

    float vignette = smoothstep(0.85, 0.25, length(p));
    col *= mix(0.65, 1.0, vignette);
    fragColor = vec4(clamp(col, 0.0, 1.0), 1.0);
}
