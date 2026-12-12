// GLSL ES 3.00 sources for the panel renderer.
//
// The shaders are embedded instead of loaded from assets: the host redirects
// `getAssets()` to the user APK, so reading shader files at runtime is not
// reliable. The glass shader is a GLES port of the DangoMusic liquid-glass
// pipeline (SDF round box, gradient normal, lens refraction, RGB dispersion,
// saturation, luma clamp, tint, top glow, specular rim).

#pragma once

namespace copper::panel::shaders {

// ---------------------------------------------------------------- shape (SDF)
inline constexpr const char *kShapeVertex = R"(#version 300 es
layout(location = 0) in vec2 a_Pos;
layout(location = 1) in vec2 a_Local;
layout(location = 2) in vec2 a_Half;
layout(location = 3) in vec4 a_Misc;         // radius, strokeWidth, shadowBlur, reserved
layout(location = 4) in vec2 a_ShadowOffset;
layout(location = 5) in vec4 a_Fill;
layout(location = 6) in vec4 a_Stroke;
layout(location = 7) in vec4 a_Shadow;

uniform vec2 u_ScreenSize;

out vec2 v_Local;
out vec2 v_Half;
out vec4 v_Misc;
out vec2 v_ShadowOffset;
out vec4 v_Fill;
out vec4 v_Stroke;
out vec4 v_Shadow;

void main() {
    v_Local = a_Local;
    v_Half = a_Half;
    v_Misc = a_Misc;
    v_ShadowOffset = a_ShadowOffset;
    v_Fill = a_Fill;
    v_Stroke = a_Stroke;
    v_Shadow = a_Shadow;
    vec2 ndc = a_Pos / u_ScreenSize * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
)";

inline constexpr const char *kShapeFragment = R"(#version 300 es
precision highp float;

in vec2 v_Local;
in vec2 v_Half;
in vec4 v_Misc;
in vec2 v_ShadowOffset;
in vec4 v_Fill;
in vec4 v_Stroke;
in vec4 v_Shadow;

out vec4 o_Color;

float sdRoundBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

vec4 over(vec4 src, vec4 dst) {
    float a = src.a + dst.a * (1.0 - src.a);
    if (a <= 0.00001) {
        return vec4(0.0);
    }
    vec3 rgb = (src.rgb * src.a + dst.rgb * dst.a * (1.0 - src.a)) / a;
    return vec4(rgb, a);
}

void main() {
    float radius = min(v_Misc.x, min(v_Half.x, v_Half.y));
    float d = sdRoundBox(v_Local, v_Half, radius);
    float aa = max(fwidth(d), 0.0001);
    float inside = 1.0 - smoothstep(-aa, 0.0, d);

    vec4 result = vec4(0.0);
    if (v_Misc.z > 0.0 && v_Shadow.a > 0.0) {
        float ds = sdRoundBox(v_Local - v_ShadowOffset, v_Half, radius);
        float falloff = 1.0 - smoothstep(-v_Misc.z * 0.5, v_Misc.z, ds);
        result = vec4(v_Shadow.rgb, v_Shadow.a * falloff * falloff);
    }

    result = over(vec4(v_Fill.rgb, v_Fill.a * inside), result);

    if (v_Misc.y > 0.0 && v_Stroke.a > 0.0) {
        float ring = inside * smoothstep(-v_Misc.y - aa, -v_Misc.y, d);
        result = over(vec4(v_Stroke.rgb, v_Stroke.a * ring), result);
    }

    o_Color = result;
}
)";

// ------------------------------------------------------------ solid / textures
inline constexpr const char *kQuadVertex = R"(#version 300 es
layout(location = 0) in vec2 a_Pos;
layout(location = 1) in vec2 a_Uv;
layout(location = 2) in vec4 a_Color;

uniform vec2 u_ScreenSize;

out vec2 v_Uv;
out vec4 v_Color;

void main() {
    v_Uv = a_Uv;
    v_Color = a_Color;
    vec2 ndc = a_Pos / u_ScreenSize * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
)";

inline constexpr const char *kSolidFragment = R"(#version 300 es
precision mediump float;
in vec2 v_Uv;
in vec4 v_Color;
out vec4 o_Color;
void main() {
    o_Color = v_Color;
}
)";

inline constexpr const char *kAlphaFragment = R"(#version 300 es
precision mediump float;
in vec2 v_Uv;
in vec4 v_Color;
uniform sampler2D u_Texture;
out vec4 o_Color;
void main() {
    float coverage = texture(u_Texture, v_Uv).r;
    o_Color = vec4(v_Color.rgb, v_Color.a * coverage);
}
)";

inline constexpr const char *kImageFragment = R"(#version 300 es
precision mediump float;
in vec2 v_Uv;
in vec4 v_Color;
uniform sampler2D u_Texture;
out vec4 o_Color;
void main() {
    o_Color = texture(u_Texture, v_Uv) * v_Color;
}
)";

// ------------------------------------------------------------------- glass
inline constexpr const char *kGlassVertex = R"(#version 300 es
layout(location = 0) in vec2 a_Pos;

uniform vec2 u_ScreenSize;

out vec2 v_Position;
out vec2 v_Screen;

void main() {
    v_Position = a_Pos;
    v_Screen = a_Pos;
    vec2 ndc = a_Pos / u_ScreenSize * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
)";

inline constexpr const char *kGlassFragment = R"(#version 300 es
precision highp float;

uniform vec2 u_ScreenSize;
uniform vec4 u_Bounds;       // x, y, width, height
uniform float u_Radius;

uniform sampler2D u_Sharp;
uniform sampler2D u_Soft;
uniform sampler2D u_Frost;
uniform float u_FrostMix;

uniform vec4 u_Tint;
uniform float u_MinLuma;
uniform float u_MaxLuma;
uniform float u_Saturation;

uniform float u_Refraction;
uniform float u_Bevel;
uniform float u_Dispersion;
uniform float u_Highlight;
uniform float u_Opacity;

in vec2 v_Position;
in vec2 v_Screen;

out vec4 o_Color;

float sdRoundBox(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float luma(vec3 c) {
    return dot(c, vec3(0.2126, 0.7152, 0.0722));
}

vec3 backdrop(vec2 screenPos, float edge) {
    vec2 uv = vec2(screenPos.x / u_ScreenSize.x, 1.0 - screenPos.y / u_ScreenSize.y);
    uv = clamp(uv, vec2(0.001), vec2(0.999));
    vec3 clear = mix(texture(u_Soft, uv).rgb, texture(u_Sharp, uv).rgb, 0.22 + 0.62 * edge);
    return mix(clear, texture(u_Frost, uv).rgb, u_FrostMix * (1.0 - 0.75 * edge));
}

void main() {
    vec2 halfSize = u_Bounds.zw * 0.5;
    vec2 p = v_Position - u_Bounds.xy - halfSize;
    float r = min(u_Radius, min(halfSize.x, halfSize.y));

    float d = sdRoundBox(p, halfSize, r);
    float aa = max(fwidth(d), 0.0001);
    float mask = 1.0 - smoothstep(-aa, 0.0, d);
    if (mask <= 0.0) {
        discard;
    }

    const float e = 0.5;
    vec2 g = vec2(
        sdRoundBox(p + vec2(e, 0.0), halfSize, r) - sdRoundBox(p - vec2(e, 0.0), halfSize, r),
        sdRoundBox(p + vec2(0.0, e), halfSize, r) - sdRoundBox(p - vec2(0.0, e), halfSize, r));
    vec2 n = length(g) > 0.00001 ? normalize(g) : vec2(0.0);

    float t = clamp(-d / max(u_Bevel, 0.001), 0.0, 1.0);
    float edge = 1.0 - t;
    float bend = edge * edge * (3.0 - 2.0 * edge);
    vec2 off = -n * bend * u_Refraction;

    vec3 col = backdrop(v_Screen + off, edge);
    if (bend * u_Refraction > 0.75) {
        col.r = backdrop(v_Screen + off * (1.0 + u_Dispersion), edge).r;
        col.b = backdrop(v_Screen + off * (1.0 - u_Dispersion), edge).b;
    }

    float l = luma(col);
    col = max(mix(vec3(l), col, u_Saturation), 0.0);
    col = mix(col, u_Tint.rgb, u_Tint.a);
    l = luma(col);
    if (l < u_MinLuma) {
        col = mix(col, vec3(1.0), (u_MinLuma - l) / max(1.0 - l, 0.001));
    } else if (l > u_MaxLuma) {
        col *= u_MaxLuma / l;
    }

    float fy = (p.y + halfSize.y) / max(u_Bounds.w, 1.0);
    col += vec3(0.035 * (1.0 - fy) * u_Highlight);

    vec2 L = normalize(vec2(-0.55, -0.83));
    float facing = dot(n, L);
    float light = max(facing, 0.0) + 0.35 * max(-facing, 0.0);
    float rim = 1.0 - smoothstep(0.0, 2.1, -d);
    float inner = pow(edge, 4.0) * 0.14;
    col += vec3(rim * (0.10 + 0.75 * light) + inner * (0.25 + 0.75 * light)) * u_Highlight;

    o_Color = vec4(clamp(col, 0.0, 1.0), mask * u_Opacity);
}
)";

// ------------------------------------------------------------- post / blur
inline constexpr const char *kFullscreenVertex = R"(#version 300 es
layout(location = 0) in vec2 a_Pos;
out vec2 v_Uv;
void main() {
    v_Uv = a_Pos * 0.5 + 0.5;
    gl_Position = vec4(a_Pos, 0.0, 1.0);
}
)";

inline constexpr const char *kBlitFragment = R"(#version 300 es
precision mediump float;
in vec2 v_Uv;
uniform sampler2D u_Texture;
out vec4 o_Color;
void main() {
    o_Color = texture(u_Texture, v_Uv);
}
)";

inline constexpr const char *kBlurFragment = R"(#version 300 es
precision mediump float;
in vec2 v_Uv;
uniform sampler2D u_Texture;
uniform vec2 u_Direction;
out vec4 o_Color;
void main() {
    vec3 c = texture(u_Texture, v_Uv).rgb * 0.2270270270;
    c += texture(u_Texture, v_Uv + u_Direction * 1.3846153846).rgb * 0.3162162162;
    c += texture(u_Texture, v_Uv - u_Direction * 1.3846153846).rgb * 0.3162162162;
    c += texture(u_Texture, v_Uv + u_Direction * 3.2307692308).rgb * 0.0702702703;
    c += texture(u_Texture, v_Uv - u_Direction * 3.2307692308).rgb * 0.0702702703;
    o_Color = vec4(c, 1.0);
}
)";

} // namespace copper::panel::shaders
