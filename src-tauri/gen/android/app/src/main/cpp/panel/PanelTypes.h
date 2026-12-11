// Shared value types for the in-game mod panel.
//
// Everything in the panel works in surface pixels with the origin at the top-left
// corner. Density-dependent sizes are expressed in dp and converted through
// `Metrics::Dp` so a single layout description works on every screen.

#pragma once

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <string>
#include <string_view>
#include <vector>

namespace copper::panel {

struct Vec2 {
    float x = 0.0f;
    float y = 0.0f;

    constexpr Vec2() = default;
    constexpr Vec2(float px, float py) : x(px), y(py) {}

    constexpr Vec2 operator+(const Vec2 &other) const { return {x + other.x, y + other.y}; }
    constexpr Vec2 operator-(const Vec2 &other) const { return {x - other.x, y - other.y}; }
    constexpr Vec2 operator*(float scale) const { return {x * scale, y * scale}; }
    constexpr bool operator==(const Vec2 &other) const { return x == other.x && y == other.y; }
};

inline float Length(const Vec2 &value) { return std::sqrt(value.x * value.x + value.y * value.y); }

struct Rect {
    float x = 0.0f;
    float y = 0.0f;
    float w = 0.0f;
    float h = 0.0f;

    constexpr Rect() = default;
    constexpr Rect(float px, float py, float pw, float ph) : x(px), y(py), w(pw), h(ph) {}

    constexpr float Left() const { return x; }
    constexpr float Top() const { return y; }
    constexpr float Right() const { return x + w; }
    constexpr float Bottom() const { return y + h; }
    constexpr float CenterX() const { return x + w * 0.5f; }
    constexpr float CenterY() const { return y + h * 0.5f; }
    constexpr Vec2 Center() const { return {CenterX(), CenterY()}; }
    constexpr bool Empty() const { return w <= 0.0f || h <= 0.0f; }

    constexpr bool Contains(float px, float py) const {
        return px >= x && px <= x + w && py >= y && py <= y + h;
    }
    constexpr bool Contains(const Vec2 &point) const { return Contains(point.x, point.y); }
    constexpr bool Intersects(const Rect &other) const {
        return x < other.x + other.w && other.x < x + w && y < other.y + other.h && other.y < y + h;
    }

    constexpr Rect Inset(float dx, float dy) const { return {x + dx, y + dy, w - dx * 2.0f, h - dy * 2.0f}; }
    constexpr Rect Inset(float amount) const { return Inset(amount, amount); }
    constexpr Rect Offset(float dx, float dy) const { return {x + dx, y + dy, w, h}; }
    constexpr Rect WithSize(float pw, float ph) const { return {x, y, pw, ph}; }

    Rect Intersect(const Rect &other) const {
        const float left = std::max(x, other.x);
        const float top = std::max(y, other.y);
        const float right = std::min(x + w, other.x + other.w);
        const float bottom = std::min(y + h, other.y + other.h);
        if (right <= left || bottom <= top) {
            return {};
        }
        return {left, top, right - left, bottom - top};
    }
};

/** Scaled rect around its own center; used by every press animation. */
inline Rect ScaledAroundCenter(const Rect &rect, float scale) {
    const float dw = rect.w * (1.0f - scale);
    const float dh = rect.h * (1.0f - scale);
    return {rect.x + dw * 0.5f, rect.y + dh * 0.5f, rect.w * scale, rect.h * scale};
}

struct Color {
    float r = 0.0f;
    float g = 0.0f;
    float b = 0.0f;
    float a = 1.0f;

    constexpr Color() = default;
    constexpr Color(float pr, float pg, float pb, float pa) : r(pr), g(pg), b(pb), a(pa) {}

    static constexpr Color FromArgb(std::uint32_t argb) {
        return {static_cast<float>((argb >> 16) & 0xFFu) / 255.0f,
                static_cast<float>((argb >> 8) & 0xFFu) / 255.0f,
                static_cast<float>(argb & 0xFFu) / 255.0f,
                static_cast<float>((argb >> 24) & 0xFFu) / 255.0f};
    }

    constexpr std::uint32_t ToArgb() const {
        const auto channel = [](float value) -> std::uint32_t {
            const float clamped = value < 0.0f ? 0.0f : (value > 1.0f ? 1.0f : value);
            return static_cast<std::uint32_t>(clamped * 255.0f + 0.5f);
        };
        return (channel(a) << 24) | (channel(r) << 16) | (channel(g) << 8) | channel(b);
    }

    constexpr Color WithAlpha(float alpha) const { return {r, g, b, alpha}; }
    constexpr Color ScaledAlpha(float scale) const { return {r, g, b, a * scale}; }
    constexpr bool Visible() const { return a > 0.001f; }

    static constexpr Color Mix(const Color &from, const Color &to, float t) {
        const float k = t < 0.0f ? 0.0f : (t > 1.0f ? 1.0f : t);
        return {from.r + (to.r - from.r) * k, from.g + (to.g - from.g) * k, from.b + (to.b - from.b) * k,
                from.a + (to.a - from.a) * k};
    }
};

inline float Luma(const Color &color) { return color.r * 0.2126f + color.g * 0.7152f + color.b * 0.0722f; }

inline float Clamp(float value, float low, float high) { return value < low ? low : (value > high ? high : value); }
inline int ClampInt(int value, int low, int high) { return value < low ? low : (value > high ? high : value); }
inline float Lerp(float from, float to, float t) { return from + (to - from) * t; }
inline float Saturate(float value) { return Clamp(value, 0.0f, 1.0f); }

/** Screen metrics shared by layout and hit testing. */
struct Metrics {
    int width = 0;
    int height = 0;
    float density = 1.0f;
    float textScale = 1.0f;
    float insetLeft = 0.0f;
    float insetTop = 0.0f;
    float insetRight = 0.0f;
    float insetBottom = 0.0f;

    float Dp(float value) const { return value * density; }
    float Sp(float value) const { return value * density * textScale; }
};

/** Android MotionEvent action codes used by the panel input path. */
enum class TouchAction : int {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
    PointerDown = 5,
    PointerUp = 6,
};

inline bool IsDownAction(TouchAction action) {
    return action == TouchAction::Down || action == TouchAction::PointerDown;
}
inline bool IsUpAction(TouchAction action) {
    return action == TouchAction::Up || action == TouchAction::PointerUp || action == TouchAction::Cancel;
}

struct TouchEvent {
    TouchAction action = TouchAction::Down;
    int pointerId = 0;
    Vec2 position;
};

struct KeyEvent {
    int keyCode = 0;
    unsigned int unicode = 0;
    bool down = false;
};

struct Shadow {
    Color color;
    float blur = 0.0f;
    float offsetX = 0.0f;
    float offsetY = 0.0f;

    constexpr bool Enabled() const { return blur > 0.0f && color.a > 0.001f; }
};

/** Case-insensitive substring test used by the module search box. */
bool ContainsIgnoreCase(std::string_view haystack, std::string_view needle);
std::string ToLowerAscii(std::string_view value);

/** Replaces invalid UTF-8 sequences so the value can cross the JNI boundary. */
std::string SanitizeUtf8(std::string_view value);

std::string TrimAscii(std::string_view value);
std::vector<std::string> SplitString(std::string_view value, char separator);
bool ParseFloat(std::string_view value, float &out);
bool ParseInt(std::string_view value, int &out);
std::string FormatFloat(float value);
std::string FormatInt(int value);

} // namespace copper::panel
