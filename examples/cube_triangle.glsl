// rsko custom terminal shader: rotating 3D cube + GPU triangle prism.
// Full GLSL 450 fragment shader with raymarched SDFs, neon rim lighting,
// soft shadows, AO, a glowing grid floor and 2x2 supersampling.
// Uses the built-in iTime / iResolution uniforms so it also works through
// the naga fallback when glslangValidator is not installed.
// Tweak AA to 1 if you want a cheaper frame on a large terminal rectangle.
#version 450 core

#define AA 2

layout(location = 0) out vec4 fragColor;

const float FLOOR_Y = -0.95;
const float TMAX = 16.0;

mat2 rot(float a) {
    float c = cos(a), s = sin(a);
    return mat2(c, -s, s, c);
}

float sdRoundBox(vec3 p, vec3 b, float r) {
    vec3 q = abs(p) - b;
    return length(max(q, 0.0)) + min(max(q.x, max(q.y, q.z)), 0.0) - r;
}

// Equilateral triangle centered at the origin (2D SDF).
float sdTriangle(vec2 p, float r) {
    const float k = 1.73205080757;
    p.x = abs(p.x) - r;
    p.y = p.y + r / k;
    if (p.x + k * p.y > 0.0) {
        p = vec2(p.x - k * p.y, -k * p.x - p.y) * 0.5;
    }
    p.x -= clamp(p.x, -2.0 * r, 0.0);
    return -length(p) * sign(p.y);
}

// Extruded triangle prism (3D SDF).
float sdTriPrism(vec3 p, float r, float h) {
    float d = sdTriangle(p.xy, r);
    vec2 w = vec2(d, abs(p.z) - h);
    return min(max(w.x, w.y), 0.0) + length(max(w, 0.0));
}

vec3 cubeLocal(vec3 p) {
    vec3 q = p - vec3(-0.96, 0.0, 0.0);
    q.xz = rot(iTime * 0.85) * q.xz;
    q.xy = rot(iTime * 0.55) * q.xy;
    return q;
}

vec3 triLocal(vec3 p) {
    vec3 t = p - vec3(0.98, 0.0, 0.0);
    t.xz = rot(-iTime * 0.72) * t.xz;
    t.yz = rot(0.35 * sin(iTime * 0.55)) * t.yz;
    return t;
}

// Materials: 0 = cube, 1 = triangle prism, 2 = floor.
float mapScene(vec3 p, out int mat) {
    float dCube = sdRoundBox(cubeLocal(p), vec3(0.52), 0.07);
    float dTri = sdTriPrism(triLocal(p), 0.72, 0.15);
    float dFloor = p.y - FLOOR_Y;

    float d = dCube;
    mat = 0;
    if (dTri < d) {
        d = dTri;
        mat = 1;
    }
    if (dFloor < d) {
        d = dFloor;
        mat = 2;
    }
    return d;
}

float mapOnly(vec3 p) {
    int m;
    return mapScene(p, m);
}

vec3 calcNormal(vec3 p) {
    const float e = 0.0015;
    const vec2 k = vec2(1.0, -1.0);
    return normalize(
        k.xyy * mapOnly(p + k.xyy * e) +
        k.yyx * mapOnly(p + k.yyx * e) +
        k.yxy * mapOnly(p + k.yxy * e) +
        k.xxx * mapOnly(p + k.xxx * e)
    );
}

float softShadow(vec3 ro, vec3 rd) {
    float res = 1.0;
    float t = 0.025;
    for (int i = 0; i < 28; i++) {
        float h = mapOnly(ro + rd * t);
        res = min(res, 12.0 * h / t);
        t += clamp(h, 0.02, 0.25);
        if (res < 0.004 || t > 6.0) {
            break;
        }
    }
    return clamp(res, 0.0, 1.0);
}

float ambientOcclusion(vec3 p, vec3 n) {
    float occ = 0.0;
    float sca = 1.0;
    for (int i = 0; i < 4; i++) {
        float h = 0.02 + 0.12 * float(i);
        float d = mapOnly(p + n * h);
        occ += max(h - d, 0.0) * sca;
        sca *= 0.72;
    }
    return clamp(1.0 - 1.8 * occ, 0.0, 1.0);
}

vec3 background(vec2 uv) {
    float r = length(uv * vec2(0.72, 0.95));
    vec3 col = mix(vec3(0.035, 0.05, 0.115), vec3(0.006, 0.008, 0.022),
                   smoothstep(0.0, 1.45, r));
    col += vec3(0.05, 0.10, 0.22) * exp(-3.0 * r);
    return col;
}

vec3 shade(vec2 fragCoord) {
    vec2 uv = (2.0 * fragCoord - iResolution.xy) / iResolution.y;

    vec3 ro = vec3(0.0, 0.38, 3.35);
    vec3 ta = vec3(0.0, 0.02, 0.0);
    vec3 ww = normalize(ta - ro);
    vec3 uu = normalize(cross(ww, vec3(0.0, 1.0, 0.0)));
    vec3 vv = cross(uu, ww);
    vec3 rd = normalize(uv.x * uu + uv.y * vv + 1.62 * ww);

    float t = 0.0;
    int mat = -1;
    bool hit = false;
    for (int i = 0; i < 88; i++) {
        vec3 p = ro + rd * t;
        int m;
        float d = mapScene(p, m);
        if (d < 0.0012 * (1.0 + 0.08 * t)) {
            mat = m;
            hit = true;
            break;
        }
        t += d;
        if (t > TMAX) {
            break;
        }
    }

    vec3 bg = background(uv);
    if (!hit) {
        return bg;
    }

    vec3 p = ro + rd * t;
    vec3 n = calcNormal(p);
    vec3 v = -rd;
    vec3 lightDir = normalize(vec3(1.1, 2.1, 1.4));
    vec3 lightCol = vec3(1.0, 0.94, 0.86);

    float diff = max(dot(n, lightDir), 0.0);
    float sh = softShadow(p + n * 0.004, lightDir);
    float fres = pow(1.0 - max(dot(n, v), 0.0), 3.0);
    vec3 h = normalize(lightDir + v);
    float spec = pow(max(dot(n, h), 0.0), 56.0);
    float ao = mat == 2 ? 1.0 : ambientOcclusion(p, n);

    vec3 col;

    if (mat == 0) {
        // Rotating cube: glossy blue metal with cyan fresnel rim.
        vec3 q = cubeLocal(p);
        vec3 base = mix(vec3(0.05, 0.12, 0.34), vec3(0.12, 0.42, 0.95),
                        0.5 + 0.5 * sin(iTime * 1.1 + q.y * 4.0 + q.x * 2.5));
        float band = smoothstep(0.08, 0.0, abs(fract(q.y * 3.0 + iTime * 0.35) - 0.5));
        col = base * (0.28 + 0.72 * diff * sh) * lightCol;
        col += vec3(0.10, 0.45, 1.0) * fres * 1.25;
        col += vec3(0.45, 0.85, 1.0) * band * 0.18;
        col += spec * lightCol * sh * 0.9;
        col *= 0.55 + 0.45 * ao;
    } else if (mat == 1) {
        // Triangle prism: dark glass with glowing magenta triangle outline.
        vec3 tq = triLocal(p);
        float edgeDist = abs(sdTriangle(tq.xy, 0.72));
        float edge = smoothstep(0.075, 0.015, edgeDist);
        float pulse = 0.72 + 0.28 * sin(iTime * 3.8 + tq.x * 5.0 + tq.y * 3.0);
        vec3 base = vec3(0.06, 0.03, 0.12);
        col = base * (0.35 + 0.65 * diff * sh) * lightCol;
        col += vec3(1.0, 0.18, 0.52) * edge * 2.0 * pulse;
        col += vec3(1.0, 0.55, 0.18) * fres * 0.85;
        col += spec * lightCol * sh * 0.7;
        col *= 0.6 + 0.4 * ao;
    } else {
        // Grid floor with colored bounce light from both objects.
        vec2 gp = p.xz * 1.65;
        vec2 gl = abs(fract(gp - 0.5) - 0.5);
        float grid = smoothstep(0.035, 0.0, min(gl.x, gl.y));
        grid *= exp(-0.12 * t);
        vec3 base = vec3(0.014, 0.019, 0.034);
        vec3 emis = vec3(0.07, 0.42, 0.55) * grid * 0.85;

        vec3 dl1 = vec3(-0.96, 0.0, 0.0) - p;
        vec3 dl2 = vec3(0.98, 0.0, 0.0) - p;
        float a1 = 1.0 / (1.0 + dot(dl1, dl1) * 1.6);
        float a2 = 1.0 / (1.0 + dot(dl2, dl2) * 1.6);
        float nl1 = max(dot(n, normalize(dl1)), 0.0);
        float nl2 = max(dot(n, normalize(dl2)), 0.0);
        vec3 bounce = vec3(0.15, 0.55, 1.0) * nl1 * a1 * 0.55
                    + vec3(1.0, 0.20, 0.55) * nl2 * a2 * 0.55;

        col = base * (0.35 + 0.65 * diff * sh) * lightCol;
        col += bounce * sh + emis;
        col += spec * lightCol * sh * 0.25;
    }

    float fog = 1.0 - exp(-0.045 * t * t);
    col = mix(col, bg, clamp(fog, 0.0, 1.0));
    return col;
}

void main() {
    vec3 col = vec3(0.0);
    for (int m = 0; m < AA; m++) {
        for (int n = 0; n < AA; n++) {
            vec2 offset = (vec2(float(m), float(n)) + 0.5) / float(AA) - 0.5;
            col += shade(gl_FragCoord.xy + offset);
        }
    }
    col /= float(AA * AA);
    col = col / (1.0 + 0.18 * col);
    col = pow(max(col, 0.0), vec3(0.92));
    fragColor = vec4(col, 1.0);
}
