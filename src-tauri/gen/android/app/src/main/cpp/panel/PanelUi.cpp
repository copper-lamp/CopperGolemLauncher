// Immediate-mode UI context and widgets: implementation.

#include "PanelUi.h"
#include "PanelLayout.h"

#include <android/keycodes.h>

#include <algorithm>
#include <cmath>

#include "PanelJni.h"
#include "PanelLog.h"
#include "pl/runtime/JavaRuntime.h"

namespace copper::panel {

namespace {

constexpr std::uint64_t kFnvOffset = 1469598103934665603ull;
constexpr std::uint64_t kFnvPrime = 1099511628211ull;

void HashBytes(std::uint64_t &hash, std::string_view value) {
    for (const char character : value) {
        hash ^= static_cast<unsigned char>(character);
        hash *= kFnvPrime;
    }
}

void AppendUtf8(std::string &out, unsigned int code) {
    if (code < 0x80u) {
        out.push_back(static_cast<char>(code));
    } else if (code < 0x800u) {
        out.push_back(static_cast<char>(0xC0u | (code >> 6)));
        out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
    } else if (code < 0x10000u) {
        out.push_back(static_cast<char>(0xE0u | (code >> 12)));
        out.push_back(static_cast<char>(0x80u | ((code >> 6) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
    } else {
        out.push_back(static_cast<char>(0xF0u | (code >> 18)));
        out.push_back(static_cast<char>(0x80u | ((code >> 12) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | ((code >> 6) & 0x3Fu)));
        out.push_back(static_cast<char>(0x80u | (code & 0x3Fu)));
    }
}

void RemoveLastUtf8(std::string &value) {
    if (value.empty()) {
        return;
    }
    std::size_t index = value.size() - 1;
    while (index > 0 && (static_cast<unsigned char>(value[index]) & 0xC0u) == 0x80u) {
        --index;
    }
    value.erase(index);
}

} // namespace

Ui::Ui(Renderer &renderer, AlphaAtlas &atlas, Theme &theme, PanelPrefs &prefs, Registry &registry, InputRouter &input)
    : mRenderer(renderer), mAtlas(atlas), mTheme(theme), mPrefs(prefs), mRegistry(registry), mInput(input) {}

void Ui::BeginFrame(const Metrics &metrics, float deltaSeconds, std::int64_t nowNanos) {
    mMetrics = metrics;
    mDelta = deltaSeconds;
    mNowNanos = nowNanos;
    ++mFrame;
    mRegions.clear();
    mContentClips.clear();

    const Pointer &pointer = mInput.Primary();
    mSuppressClicks = mScrollActiveId != 0 && pointer.dragging;
    if (mScrollActiveId != 0 && !pointer.down) {
        mScrollActiveId = 0;
    }
}

void Ui::EndFrame() {
    const Pointer &pointer = mInput.Primary();
    if (pointer.pressed && mFocusedField != 0 && !mFocusedFieldRect.Contains(pointer.position)) {
        ClearTextFocus();
    }
    if (!pointer.down) {
        mActiveId = 0;
        mLongPressId = 0;
    }

    if ((mFrame % 600) == 0) {
        const std::uint64_t horizon = mFrame > 600 ? mFrame - 600 : 0;
        for (auto it = mSprings.begin(); it != mSprings.end();) {
            it = it->second.lastFrame < horizon ? mSprings.erase(it) : std::next(it);
        }
        for (auto it = mFields.begin(); it != mFields.end();) {
            it = it->second.lastFrame < horizon ? mFields.erase(it) : std::next(it);
        }
        for (auto it = mScrolls.begin(); it != mScrolls.end();) {
            it = it->second.lastFrame < horizon ? mScrolls.erase(it) : std::next(it);
        }
    }
}

void Ui::PushScope(std::string_view scope) { mScopes.emplace_back(scope); }

void Ui::PopScope() {
    if (!mScopes.empty()) {
        mScopes.pop_back();
    }
}

std::uint64_t Ui::Id(std::string_view label) const {
    std::uint64_t hash = kFnvOffset;
    for (const std::string &scope : mScopes) {
        HashBytes(hash, scope);
        hash ^= static_cast<unsigned char>('/');
        hash *= kFnvPrime;
    }
    HashBytes(hash, label);
    return hash;
}

Spring &Ui::SpringFor(std::uint64_t id, const SpringPreset &preset, float initial) {
    auto [iterator, inserted] = mSprings.try_emplace(id);
    SpringSlot &slot = iterator->second;
    if (inserted || slot.lastFrame + 1 < mFrame) {
        slot.spring.Snap(initial);
        slot.spring.ResetTiming();
    }
    slot.lastFrame = mFrame;
    slot.spring.Configure(preset);
    return slot.spring;
}

float Ui::Animate(std::uint64_t id, float target, const SpringPreset &preset) {
    return SpringFor(id, preset, target).Tick(target, mNowNanos);
}

Ui::PaintScope::PaintScope(Ui &ui, Vec2 pivot, float scale, Vec2 offset, float opacity)
    : mUi(ui), mOffset(ui.mPaintOffset), mScale(ui.mPaintScale), mOpacity(ui.mPaintOpacity) {
    ui.mPaintOffset = mOffset + (offset + pivot * (1.0f - scale)) * mScale;
    ui.mPaintScale *= scale;
    ui.mPaintOpacity *= opacity;
}

Ui::PaintScope::~PaintScope() {
    mUi.mPaintOffset = mOffset;
    mUi.mPaintScale = mScale;
    mUi.mPaintOpacity = mOpacity;
}

Vec2 Ui::PaintPoint(const Vec2 &point) const { return point * mPaintScale + mPaintOffset; }

Rect Ui::PaintRect(const Rect &rect) const {
    const Vec2 origin = PaintPoint({rect.x, rect.y});
    return {origin.x, origin.y, rect.w * mPaintScale, rect.h * mPaintScale};
}

const Pointer &Ui::PointerState() const {
    static const Pointer idle;
    return mInteractive ? mInput.Primary() : idle;
}

const std::vector<KeyEvent> &Ui::Keys() const {
    static const std::vector<KeyEvent> empty;
    return mInteractive ? mInput.Keys() : empty;
}

void Ui::CancelPointerCapture() {
    mActiveId = 0;
    mLongPressId = 0;
    mScrollActiveId = 0;
}

void Ui::AddRegion(const Rect &rect) {
    if (!mInteractive || rect.w <= 0.0f || rect.h <= 0.0f) {
        return;
    }
    const Rect visible = mContentClips.empty() ? rect : rect.Intersect(mContentClips.back());
    if (visible.w > 0.0f && visible.h > 0.0f) mRegions.push_back(visible);
}

void Ui::HandlePress(const Rect &rect, std::uint64_t id) {
    const Pointer &pointer = PointerState();
    if (mInteractive && pointer.pressed && mActiveId == 0 && Hit(rect, pointer.downPosition)) {
        mActiveId = id;
        mLongPressId = 0;
    }
}

bool Ui::Clicked(const Rect &rect, std::uint64_t id) {
    AddRegion(rect);
    if (!mInteractive || mSuppressClicks) {
        return false;
    }
    const Pointer &pointer = PointerState();
    HandlePress(rect, id);
    if (mActiveId == id && pointer.released) {
        const bool inside = !pointer.cancelled && Hit(rect, pointer.position);
        mActiveId = 0;
        return inside;
    }
    return false;
}

bool Ui::PressedInside(const Rect &rect, std::uint64_t id) {
    AddRegion(rect);
    const Pointer &pointer = PointerState();
    HandlePress(rect, id);
    return mActiveId == id && pointer.down;
}

bool Ui::Claim(const Rect &rect, std::uint64_t id) {
    AddRegion(rect);
    HandlePress(rect, id);
    if (mActiveId != id || !PointerState().down) return false;
    mScrollActiveId = 0; // explicit drag controls own the gesture
    return true;
}

bool Ui::LongPressed(const Rect &rect, std::uint64_t id) {
    const Pointer &pointer = PointerState();
    if (mActiveId != id || !pointer.down || !pointer.longPressed) {
        return false;
    }
    if (mLongPressId == id) {
        return false;
    }
    mLongPressId = id;
    return Hit(rect, pointer.downPosition);
}

float Ui::PressAmount(std::uint64_t id, const Rect &rect) {
    const Pointer &pointer = PointerState();
    const bool active = mActiveId == id && pointer.down && Hit(rect, pointer.position);
    return Saturate(Animate(id ^ 0x9E3779B97F4A7C15ull, active ? 1.0f : 0.0f, springs::kPress));
}

int Ui::FontHandle(const std::string &fontId, int weight) {
    if (fontId.empty()) {
        const int index = weight >= 700 ? 2 : (weight >= 500 ? 1 : 0);
        static thread_local int cached[3] = {-1, -1, -1};
        if (cached[index] < 0) {
            cached[index] = Jni::FontHandle(std::string(), weight);
        }
        return cached[index];
    }
    const std::string key = fontId + "#" + std::to_string(weight);
    const auto cached = mFontHandles.find(key);
    if (cached != mFontHandles.end()) {
        return cached->second;
    }
    const int handle = Jni::FontHandle(fontId, weight);
    mFontHandles[key] = handle;
    return handle;
}

int Ui::ResolveFont(int fontHandle, int weight) {
    if (fontHandle == 0 && weight >= 700) {
        const int bold = FontHandle(std::string(), 700);
        return bold >= 0 ? bold : fontHandle;
    }
    return fontHandle;
}

float Ui::MeasureText(std::string_view text, float sizeSp, int weight, int fontHandle) {
    if (text.empty()) {
        return 0.0f;
    }
    return mAtlas.MeasureText(ResolveFont(fontHandle, weight), mMetrics.Sp(sizeSp), text);
}

float Ui::MeasureTextPx(std::string_view text, float sizePx, int weight, int fontHandle) {
    if (text.empty()) {
        return 0.0f;
    }
    return mAtlas.MeasureText(ResolveFont(fontHandle, weight), sizePx, text);
}

void Ui::DrawTextPx(std::string_view text, float x, float baselineY, float sizePx, const Color &color, int weight,
                    TextAlign align, int fontHandle) {
    if (text.empty() || !color.Visible()) {
        return;
    }
    const AtlasEntry *entry = mAtlas.Text(ResolveFont(fontHandle, weight), sizePx, text);
    if (entry == nullptr) {
        return;
    }
    float drawX = x;
    if (align == TextAlign::Center) {
        drawX = x - entry->advance * 0.5f;
    } else if (align == TextAlign::Right) {
        drawX = x - entry->advance;
    }
    const Rect destination{drawX - entry->pad, baselineY + entry->ascent - entry->pad, static_cast<float>(entry->width),
                           static_cast<float>(entry->height)};
    mRenderer.DrawAlpha(PaintRect(destination), *entry, color.ScaledAlpha(mPaintOpacity));
}

void Ui::DrawText(std::string_view text, float x, float baselineY, float sizeSp, const Color &color, int weight,
                  TextAlign align, int fontHandle) {
    if (text.empty() || !color.Visible()) {
        return;
    }
    const float sizePx = mMetrics.Sp(sizeSp);
    const AtlasEntry *entry = mAtlas.Text(ResolveFont(fontHandle, weight), sizePx, text);
    if (entry == nullptr) {
        return;
    }
    float drawX = x;
    if (align == TextAlign::Center) {
        drawX = x - entry->advance * 0.5f;
    } else if (align == TextAlign::Right) {
        drawX = x - entry->advance;
    }
    const Rect destination{drawX - entry->pad, baselineY + entry->ascent - entry->pad, static_cast<float>(entry->width),
                           static_cast<float>(entry->height)};
    mRenderer.DrawAlpha(PaintRect(destination), *entry, color.ScaledAlpha(mPaintOpacity));
}

const std::string &Ui::FitText(std::string_view text, float maxWidth, float sizeSp, int weight, int fontHandle) {
    mFitBuffer.assign(text);
    if (maxWidth <= 0.0f || text.empty()) {
        return mFitBuffer;
    }
    if (MeasureText(text, sizeSp, weight, fontHandle) <= maxWidth) {
        return mFitBuffer;
    }
    const float ellipsis = MeasureText("…", sizeSp, weight, fontHandle);
    const float budget = maxWidth - ellipsis;
    if (budget <= 0.0f) {
        mFitBuffer = "…";
        return mFitBuffer;
    }
    std::size_t low = 0;
    std::size_t high = text.size();
    while (low < high) {
        const std::size_t middle = low + (high - low + 1) / 2;
        std::size_t end = middle;
        while (end < text.size() && (static_cast<unsigned char>(text[end]) & 0xC0u) == 0x80u) {
            ++end;
        }
        if (MeasureText(text.substr(0, end), sizeSp, weight, fontHandle) <= budget) {
            low = end;
            if (end >= text.size()) {
                break;
            }
        } else {
            high = middle - 1;
        }
    }
    mFitBuffer.assign(text.substr(0, low));
    mFitBuffer.append("…");
    return mFitBuffer;
}

void Ui::DrawTextInBox(std::string_view text, const Rect &box, float sizeSp, const Color &color, int weight,
                       TextAlign align, int fontHandle) {
    if (text.empty() || !color.Visible() || box.w <= 0.0f) {
        return;
    }
    const std::string &fitted = FitText(text, box.w, sizeSp, weight, fontHandle);
    const float sizePx = mMetrics.Sp(sizeSp);
    const TextMetrics *metrics = mAtlas.Metrics(ResolveFont(fontHandle, weight), sizePx);
    const float ascent = metrics != nullptr ? metrics->ascent : -sizePx * 0.8f;
    const float descent = metrics != nullptr ? metrics->descent : sizePx * 0.22f;
    const float lineHeight = descent - ascent;
    const float baseline = box.y + (box.h - lineHeight) * 0.5f - ascent;
    float x = box.x;
    if (align == TextAlign::Center) {
        x = box.x + box.w * 0.5f;
    } else if (align == TextAlign::Right) {
        x = box.x + box.w;
    }
    DrawText(fitted, x, baseline, sizeSp, color, weight, align, fontHandle);
}

void Ui::DrawIcon(Icon icon, const Rect &rect, const Color &color) {
    if (!color.Visible() || rect.w <= 0.0f) {
        return;
    }
    const AtlasEntry *entry = mAtlas.IconGlyph(icon, rect.w);
    if (entry == nullptr) {
        return;
    }
    const Rect destination{rect.x + (rect.w - static_cast<float>(entry->width)) * 0.5f,
                           rect.y + (rect.h - static_cast<float>(entry->height)) * 0.5f, static_cast<float>(entry->width),
                           static_cast<float>(entry->height)};
    mRenderer.DrawAlpha(PaintRect(destination), *entry, color.ScaledAlpha(mPaintOpacity));
}

void Ui::FillRounded(const Rect &rect, float radius, const Color &color) {
    mRenderer.DrawRoundedRect(PaintRect(rect), radius * mPaintScale, color.ScaledAlpha(mPaintOpacity));
}

void Ui::StrokeRounded(const Rect &rect, float radius, const Color &color, float width) {
    // Color{} is opaque black. An outline must leave the existing surface intact.
    mRenderer.DrawRoundedRect(PaintRect(rect), radius * mPaintScale, Color{0.0f, 0.0f, 0.0f, 0.0f},
                              color.ScaledAlpha(mPaintOpacity), width * mPaintScale);
}

void Ui::FillShadowed(const Rect &rect, float radius, const Color &fill, const Shadow &shadow) {
    Shadow painted = shadow;
    painted.color = painted.color.ScaledAlpha(mPaintOpacity);
    painted.blur *= mPaintScale;
    painted.offsetX *= mPaintScale;
    painted.offsetY *= mPaintScale;
    mRenderer.DrawShadowedRect(PaintRect(rect), radius * mPaintScale, fill.ScaledAlpha(mPaintOpacity), painted);
}

void Ui::DrawLine(const Vec2 &from, const Vec2 &to, const Color &color, float width) {
    mRenderer.DrawLine(PaintPoint(from), PaintPoint(to), color.ScaledAlpha(mPaintOpacity), width * mPaintScale);
}

void Ui::DrawTriangle(const Vec2 &a, const Vec2 &b, const Vec2 &c, const Color &color) {
    mRenderer.DrawTriangle(PaintPoint(a), PaintPoint(b), PaintPoint(c), color.ScaledAlpha(mPaintOpacity));
}

bool Ui::Button(const Rect &rect, std::uint64_t id, std::string_view label, Icon icon, const Color &fill,
                const Color &labelColor, float radius, float sizeSp, bool enabled) {
    AddRegion(rect);
    bool clicked = false;
    if (enabled) {
        clicked = Clicked(rect, id);
    }
    const float press = enabled ? PressAmount(id, rect) : 0.0f;
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.035f * press);
    const Color background = enabled ? fill : Color::Mix(fill, Color{0.0f, 0.0f, 0.0f, fill.a}, 0.4f);
    FillRounded(draw, radius, background);
    if (press > 0.01f) {
        const Color overlay = mTheme.ContentIsLight() ? Color{0.0f, 0.0f, 0.0f, 0.08f * press}
                                                      : Color{1.0f, 1.0f, 1.0f, 0.10f * press};
        FillRounded(draw, radius, overlay);
    }
    const Color ink = enabled ? labelColor : Color::Mix(labelColor, Color{0.0f, 0.0f, 0.0f, labelColor.a}, 0.45f);

    const float sizePx = mMetrics.Sp(sizeSp);
    const float iconSize = mMetrics.Dp(sizeSp + 3.0f);
    const float gap = mMetrics.Dp(6.0f);
    const float textWidth = MeasureText(label, sizeSp, 500);
    const bool hasIcon = icon != Icon::Count;
    const float total = textWidth + (hasIcon ? iconSize + gap : 0.0f);
    float cursor = draw.CenterX() - total * 0.5f;
    if (hasIcon) {
        DrawIcon(icon, Rect{cursor, draw.CenterY() - iconSize * 0.5f, iconSize, iconSize}, ink);
        cursor += iconSize + gap;
    }
    const TextMetrics *metrics = mAtlas.Metrics(FontHandle(std::string(), 500), sizePx);
    const float ascent = metrics != nullptr ? metrics->ascent : -sizePx * 0.8f;
    const float descent = metrics != nullptr ? metrics->descent : sizePx * 0.22f;
    const float baseline = draw.CenterY() - (descent - ascent) * 0.5f - ascent;
    DrawText(label, cursor, baseline, sizeSp, ink, 500, TextAlign::Left);
    return clicked;
}

bool Ui::IconButton(const Rect &rect, std::uint64_t id, Icon icon, const Color &tint, float radius, const Color &fill,
                    bool enabled) {
    AddRegion(rect);
    bool clicked = false;
    if (enabled) {
        clicked = Clicked(rect, id);
    }
    const float press = enabled ? PressAmount(id, rect) : 0.0f;
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.08f * press);
    if (fill.Visible()) {
        FillRounded(draw, radius, fill);
    }
    if (press > 0.01f) {
        const Color overlay = mTheme.ContentIsLight() ? Color{0.0f, 0.0f, 0.0f, 0.08f * press}
                                                      : Color{1.0f, 1.0f, 1.0f, 0.10f * press};
        FillRounded(draw, radius, overlay);
    }
    const float iconSize = std::min(draw.w, draw.h) * 0.6f;
    DrawIcon(icon, Rect{draw.CenterX() - iconSize * 0.5f, draw.CenterY() - iconSize * 0.5f, iconSize, iconSize},
             enabled ? tint : Color::Mix(tint, Color{0.0f, 0.0f, 0.0f, tint.a}, 0.45f));
    return clicked;
}

bool Ui::Toggle(const Rect &rect, std::uint64_t id, bool *value, const Tokens &tokens) {
    AddRegion(rect);
    bool changed = false;
    if (Clicked(rect, id)) {
        *value = !*value;
        changed = true;
    }
    const float animated = Animate(id, *value ? 1.0f : 0.0f, springs::kToggle);
    const float press = PressAmount(id, rect);
    const float radius = rect.h * 0.5f;
    const Color track = Color::Mix(tokens.surfacePressed, tokens.accent, animated);
    FillRounded(rect, radius, track);

    const float inset = mMetrics.Dp(3.0f);
    const float knobRadius = std::max(1.0f, rect.h * 0.5f - inset);
    const float travel = std::max(0.0f, rect.w - rect.h);
    const float stretch = press * mMetrics.Dp(3.0f);
    const float knobX = rect.x + rect.h * 0.5f + travel * Saturate(animated);
    const Color knob = Color::Mix(tokens.onSurfaceVariant, Color{1.0f, 1.0f, 1.0f, 1.0f}, animated);
    FillRounded(Rect{knobX - knobRadius - stretch * 0.5f, rect.CenterY() - knobRadius, knobRadius * 2.0f + stretch,
                     knobRadius * 2.0f},
                knobRadius, knob);
    return changed;
}

bool Ui::Slider(const Rect &rect, std::uint64_t id, float value, float min, float max, float step, float *out,
                const Tokens &tokens) {
    AddRegion(rect);
    const Pointer &pointer = PointerState();
    if (mInteractive && pointer.pressed && mActiveId == 0 && Hit(rect, pointer.position)) {
        mActiveId = id;
        mScrollActiveId = 0; // sliders own their gesture, never also scroll the list
    }
    bool changed = false;
    if (mActiveId == id && pointer.down) {
        const float ratio = Clamp((pointer.position.x - rect.x) / std::max(1.0f, rect.w), 0.0f, 1.0f);
        float next = min + ratio * (max - min);
        if (step > 0.0f) {
            next = std::round(next / step) * step;
        }
        next = Clamp(next, min, max);
        if (std::fabs(next - value) > 1e-5f) {
            *out = next;
            changed = true;
        }
    }

    const auto ratioFor = [&](float number) { return Saturate((number - min) / std::max(1e-6f, max - min)); };
    const float target = ratioFor(value);
    Spring &position = SpringFor(id ^ 0xB5297A4Dull, springs::kSlider, target);
    if (mActiveId == id && pointer.down) {
        // Match the quantized value on the very frame it changes, without introducing drag latency.
        position.Snap(ratioFor(changed ? *out : value));
    } else {
        position.Step(target, mDelta);
    }
    const float ratio = Saturate(position.Value());
    const float trackHeight = mMetrics.Dp(4.0f);
    const Rect track{rect.x, rect.CenterY() - trackHeight * 0.5f, rect.w, trackHeight};
    FillRounded(track, trackHeight * 0.5f, tokens.surfacePressed);
    const float fillWidth = rect.w * ratio;
    if (fillWidth > 0.5f) {
        FillRounded(Rect{track.x, track.y, fillWidth, track.h}, trackHeight * 0.5f, tokens.accent);
    }
    const float thumbRadius = mMetrics.Dp(9.0f) * (1.0f + 0.12f * PressAmount(id, rect));
    const Vec2 center{rect.x + fillWidth, rect.CenterY()};
    Shadow shadow;
    shadow.color = Color{0.0f, 0.0f, 0.0f, 0.28f};
    shadow.blur = mMetrics.Dp(6.0f);
    shadow.offsetY = mMetrics.Dp(2.0f);
    FillShadowed(Rect{center.x - thumbRadius, center.y - thumbRadius, thumbRadius * 2.0f, thumbRadius * 2.0f},
                 thumbRadius, Color{1.0f, 1.0f, 1.0f, 1.0f}, shadow);
    return changed;
}

bool Ui::Chip(const Rect &rect, std::uint64_t id, std::string_view label, bool selected, const Tokens &tokens,
              float sizeSp) {
    AddRegion(rect);
    const bool clicked = Clicked(rect, id);
    const float press = PressAmount(id, rect);
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.04f * press);
    const float radius = draw.h * 0.5f;
    const float selection = Animate(id ^ 0x68E31DA4ull, selected ? 1.0f : 0.0f, springs::kSection);
    FillRounded(draw, radius, Color::Mix(tokens.surface, tokens.accent, selection));
    DrawTextInBox(label, draw, sizeSp, Color::Mix(tokens.onSurfaceVariant, tokens.onAccent, selection), 500,
                  TextAlign::Center);
    return clicked;
}

bool Ui::Segmented(const Rect &rect, std::uint64_t id, const std::vector<std::string> &options, int selected, int *out,
                   const Tokens &tokens) {
    AddRegion(rect);
    if (options.empty()) {
        return false;
    }
    const float radius = mMetrics.Dp(mTheme.ElementRadius());
    FillRounded(rect, radius, tokens.surface);
    const float itemWidth = rect.w / static_cast<float>(options.size());
    const float inset = mMetrics.Dp(2.0f);
    bool changed = false;
    for (std::size_t index = 0; index < options.size(); ++index) {
        const Rect item{rect.x + itemWidth * static_cast<float>(index), rect.y, itemWidth, rect.h};
        if (Clicked(item, id + static_cast<std::uint64_t>(index) + 1)) {
            *out = static_cast<int>(index);
            changed = true;
        }
    }
    const int next = changed ? *out : selected;
    const int last = static_cast<int>(options.size()) - 1;
    const bool hasSelection = next >= 0 && next <= last;
    const float position = Clamp(Animate(id ^ 0x1B56C4E9ull, static_cast<float>(ClampInt(next, 0, last)),
                                         springs::kSection), 0.0f, static_cast<float>(last));
    if (hasSelection) {
        const Rect indicator{rect.x + itemWidth * position, rect.y, itemWidth, rect.h};
        FillRounded(indicator.Inset(inset), std::max(0.0f, radius - inset), tokens.accent);
    }
    for (std::size_t index = 0; index < options.size(); ++index) {
        const Rect item{rect.x + itemWidth * static_cast<float>(index), rect.y, itemWidth, rect.h};
        const float press = PressAmount(id + static_cast<std::uint64_t>(index) + 1, item);
        if (press > 0.01f) {
            FillRounded(item.Inset(inset), std::max(0.0f, radius - inset),
                        mTheme.ContentIsLight() ? Color{0.0f, 0.0f, 0.0f, 0.06f * press}
                                                : Color{1.0f, 1.0f, 1.0f, 0.07f * press});
        }
        const float selection = hasSelection ? Saturate(1.0f - std::fabs(position - static_cast<float>(index))) : 0.0f;
        DrawTextInBox(options[index], item, 12.0f, Color::Mix(tokens.onSurfaceVariant, tokens.onAccent, selection),
                      500, TextAlign::Center);
    }
    return changed;
}

void Ui::ApplyTextEvents(std::string *text) {
    for (const std::string &committed : mInput.Texts()) {
        if (committed.empty()) {
            continue;
        }
        text->append(SanitizeUtf8(committed));
    }
    for (const KeyEvent &key : Keys()) {
        if (!key.down) {
            continue;
        }
        if (key.keyCode == AKEYCODE_DEL || key.keyCode == AKEYCODE_FORWARD_DEL) {
            RemoveLastUtf8(*text);
            continue;
        }
        if (key.unicode >= 0x20u && key.unicode != 0x7Fu) {
            AppendUtf8(*text, key.unicode);
        }
    }
}

bool Ui::TextField(const Rect &rect, std::uint64_t id, std::string *text, std::string_view placeholder, bool multiline,
                   const Tokens &tokens, Icon leadingIcon) {
    AddRegion(rect);
    TextFieldState &state = mFields[id];
    state.lastFrame = mFrame;
    state.rect = rect;

    const Pointer &pointer = PointerState();
    if (mInteractive && pointer.pressed && Hit(rect, pointer.position)) {
        if (mFocusedField != id) {
            if (mFocusedField != 0) {
                const auto previous = mFields.find(mFocusedField);
                if (previous != mFields.end()) {
                    previous->second.focused = false;
                }
            }
            mFocusedField = id;
            mFocusedFieldRect = rect;
            state.focused = true;
            state.blink = 0.0f;
            pl::runtime::CallActivityVoidMethod("showSoftKeyboard");
        }
    }

    bool changed = false;
    const bool focused = mFocusedField == id;
    if (focused) {
        const std::size_t before = text->size();
        ApplyTextEvents(text);
        for (const KeyEvent &key : Keys()) {
            if (!key.down) {
                continue;
            }
            if (key.keyCode == AKEYCODE_ESCAPE) {
                ClearTextFocus();
            } else if (key.keyCode == AKEYCODE_ENTER || key.keyCode == AKEYCODE_NUMPAD_ENTER) {
                if (multiline) {
                    text->push_back('\n');
                } else {
                    ClearTextFocus();
                }
            }
        }
        changed = text->size() != before;
        state.blink += mDelta;
    }

    const float radius = mMetrics.Dp(mTheme.ElementRadius());
    FillRounded(rect, radius, tokens.surface);
    const float focus = Saturate(Animate(id ^ 0xC2B2AE35ull, mFocusedField == id ? 1.0f : 0.0f, springs::kFade));
    if (focus > 0.001f) {
        const PaintScope ring(*this, {}, 1.0f, {}, focus);
        StrokeRounded(rect, radius, tokens.accent, mMetrics.Dp(1.5f));
    }

    const float padding = mMetrics.Dp(10.0f);
    float leadOffset = 0.0f;
    if (leadingIcon != Icon::Count) {
        const float iconSize = mMetrics.Dp(16.0f);
        leadOffset = iconSize + mMetrics.Dp(6.0f);
        DrawIcon(leadingIcon, Rect{rect.x + padding, rect.CenterY() - iconSize * 0.5f, iconSize, iconSize},
                 Color::Mix(tokens.onSurfaceVariant, tokens.accent, focus));
    }
    const Rect inner{rect.x + padding + leadOffset, rect.y, rect.w - padding * 2.0f - leadOffset, rect.h};
    if (text->empty() && !placeholder.empty()) {
        DrawTextInBox(placeholder, inner, 12.5f, tokens.onSurfaceDisabled, 400);
    } else if (!multiline) {
        DrawTextInBox(*text, inner, 12.5f, tokens.onSurface, 400);
    } else {
        // Render the tail of the buffer so the caret stays visible.
        const float lineHeight = mMetrics.Sp(12.5f) * 1.35f;
        const int visibleLines = std::max(1, static_cast<int>(inner.h / lineHeight));
        std::vector<std::string> lines = SplitString(*text, '\n');
        const std::size_t first = lines.size() > static_cast<std::size_t>(visibleLines)
                                      ? lines.size() - static_cast<std::size_t>(visibleLines)
                                      : 0;
        for (std::size_t index = first; index < lines.size(); ++index) {
            const Rect line{inner.x, inner.y + lineHeight * static_cast<float>(index - first), inner.w, lineHeight};
            DrawTextInBox(lines[index], line, 12.5f, tokens.onSurface, 400);
        }
    }

    if (focused && std::fmod(state.blink, 1.0f) < 0.55f) {
        float caretX = inner.x;
        if (!text->empty()) {
            if (multiline) {
                const std::vector<std::string> lines = SplitString(*text, '\n');
                if (!lines.empty()) {
                    caretX += MeasureText(lines.back(), 12.5f, 400);
                }
            } else {
                caretX += MeasureText(*text, 12.5f, 400);
            }
        }
        const float caretHeight = mMetrics.Sp(12.5f) * 1.1f;
        const float caretY = multiline ? inner.Bottom() - caretHeight - mMetrics.Dp(4.0f)
                                       : rect.CenterY() - caretHeight * 0.5f;
        FillRounded(Rect{caretX + mMetrics.Dp(1.0f), caretY, mMetrics.Dp(1.5f), caretHeight}, mMetrics.Dp(0.75f),
                    tokens.accent);
    }
    return changed;
}

void Ui::ClearTextFocus() {
    if (mFocusedField == 0) {
        return;
    }
    const auto previous = mFields.find(mFocusedField);
    if (previous != mFields.end()) {
        previous->second.focused = false;
    }
    mFocusedField = 0;
    pl::runtime::CallActivityVoidMethod("hideSoftKeyboard");
}

Rect Ui::ScrollContent(const Rect &view) const {
    return LayoutScroll(view, mMetrics.density, 0.0f, 0.0f).content;
}

void Ui::PushContentClip(const Rect &rect) {
    mContentClips.push_back(mContentClips.empty() ? rect : rect.Intersect(mContentClips.back()));
    mRenderer.PushClip(PaintRect(rect));
}

void Ui::PopContentClip() {
    mRenderer.PopClip();
    mContentClips.pop_back();
}

bool Ui::Hit(const Rect &rect, const Vec2 &point) const {
    if (!mContentClips.empty()) {
        const Rect visible = rect.Intersect(mContentClips.back());
        return !visible.Empty() && visible.Contains(point);
    }
    return !rect.Empty() && rect.Contains(point);
}

bool Ui::ScrollArea(const Rect &view, std::uint64_t id, float contentHeight, float *offset) {
    AddRegion(ScrollContent(view));
    ScrollState &state = mScrolls[id];
    state.lastFrame = mFrame;
    const Pointer &pointer = PointerState();
    const float maxOffset = std::max(0.0f, contentHeight - view.h);

    if (state.dragging && mScrollActiveId != id) {
        state.dragging = false;
        if (pointer.down || pointer.cancelled) state.velocity = 0.0f;
    }
    if (mInteractive && maxOffset > 0.0f && pointer.pressed && Hit(ScrollContent(view), pointer.downPosition) &&
        mActiveId == 0 && mScrollActiveId == 0) {
        mScrollActiveId = id;
        state.dragging = true;
        state.dragStartOffset = state.offset;
        state.dragStartY = pointer.position.y;
        state.velocity = 0.0f;
    }

    if (state.dragging) {
        if (pointer.down) {
            if (pointer.dragging) {
                mSuppressClicks = true;
                state.offset = state.dragStartOffset - (pointer.position.y - state.dragStartY);
                if (pointer.moved && mDelta > 1e-4f) {
                    state.velocity = -pointer.delta.y / mDelta;
                }
            }
        } else {
            state.dragging = false;
            if (mScrollActiveId == id) {
                mScrollActiveId = 0;
            }
        }
    } else if (std::fabs(state.velocity) > 20.0f) {
        state.offset += state.velocity * mDelta;
        state.velocity *= std::exp(-4.5f * mDelta);
    } else {
        state.velocity = 0.0f;
    }

    if (state.offset < 0.0f) {
        state.offset = 0.0f;
        state.velocity = 0.0f;
    } else if (state.offset > maxOffset) {
        state.offset = maxOffset;
        state.velocity = 0.0f;
    }
    *offset = state.offset;
    return state.dragging;
}

void Ui::DrawScrollbar(const Rect &view, float offset, float contentHeight, const Tokens &tokens) {
    const Rect thumb = LayoutScroll(view, mMetrics.density, contentHeight, offset).thumb;
    if (!thumb.Empty()) FillRounded(thumb, thumb.w * 0.5f, tokens.onSurfaceDisabled);
}

bool Ui::Swatch(const Rect &rect, std::uint64_t id, std::uint32_t argb, bool selected, const Tokens &tokens) {
    AddRegion(rect);
    const bool clicked = Clicked(rect, id);
    const float press = PressAmount(id, rect);
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.08f * press);
    const float radius = mMetrics.Dp(mTheme.ElementRadius());
    if (selected) {
        StrokeRounded(draw.Inset(-mMetrics.Dp(3.0f)), radius + mMetrics.Dp(3.0f), tokens.onSurface, mMetrics.Dp(2.0f));
    }
    FillRounded(draw, radius, Color::FromArgb(argb));
    return clicked;
}

bool Ui::KeybindButton(const Rect &rect, std::uint64_t id, std::string_view label, bool capturing, const Tokens &tokens) {
    AddRegion(rect);
    const bool clicked = Clicked(rect, id);
    const float press = PressAmount(id, rect);
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.03f * press);
    const float radius = mMetrics.Dp(mTheme.ElementRadius());
    FillRounded(draw, radius, capturing ? tokens.accent : tokens.surface);
    if (capturing) {
        StrokeRounded(draw, radius, tokens.accent, mMetrics.Dp(1.5f));
    }
    DrawTextInBox(label, draw, 12.0f, capturing ? tokens.onAccent : tokens.onSurface, 500, TextAlign::Center);
    return clicked;
}

void Ui::Notify(const std::string &id, std::string_view title, std::string_view message, Icon icon) {
    if (mNotifier == nullptr) {
        return;
    }
    NotificationRequest request;
    request.id = id;
    request.title = std::string(title);
    request.message = std::string(message);
    request.icon = icon;
    mNotifier->Notify(request);
}

} // namespace copper::panel
