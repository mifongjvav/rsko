// rsko custom terminal shader example (full GLSL fragment shader).
// Classic RGB triangle: red/green/blue at the three vertices, interpolated
// across the triangle via barycentric coordinates.
#version 450 core
layout(location = 0) out vec4 FragColor;

void main()
{
    vec2 uv = gl_FragCoord.xy / iResolution.xy;

    // Three triangle vertices: left red, right green, top blue.
    vec2 p0 = vec2(0.15, 0.10);
    vec2 p1 = vec2(0.85, 0.10);
    vec2 p2 = vec2(0.50, 0.90);

    vec2 v0 = p1 - p0;
    vec2 v1 = p2 - p0;
    vec2 v2 = uv - p0;

    float den = v0.x * v1.y - v1.x * v0.y;
    float g = (v2.x * v1.y - v1.x * v2.y) / den;
    float b = (v0.x * v2.y - v2.x * v0.y) / den;
    float r = 1.0 - g - b;

    if (r < 0.0 || g < 0.0 || b < 0.0)
        FragColor = vec4(0.0, 0.0, 0.0, 1.0);
    else
        FragColor = vec4(r, g, b, 1.0);
}
