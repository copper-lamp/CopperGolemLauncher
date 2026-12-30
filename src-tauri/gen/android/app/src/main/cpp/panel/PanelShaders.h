// GLSL ES 3.00 sources for the panel renderer.
//
// The shaders are embedded instead of loaded from assets: the host redirects
// `getAssets()` to the user APK, so reading shader files at runtime is not
// reliable.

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

} // namespace copper::panel::shaders
