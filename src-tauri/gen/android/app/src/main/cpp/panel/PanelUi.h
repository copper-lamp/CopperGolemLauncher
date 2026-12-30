// Immediate-mode UI context and widgets.
//
// Views describe what they want on screen and the context turns that into
// batches, springs and input handling. Interactive widgets register their rect
// with the context; the shell publishes those rects so the main thread knows
// which touches the panel owns.

#pragma once

#include <cstdint>
#include <functional>
#include <string>
#include <string_view>
#include <unordered_map>
#include <vector>

#include "PanelAtlas.h"
#include "PanelBatch.h"
#include "PanelInput.h"
#include "PanelPrefs.h"
#include "PanelRegistry.h"
#include "PanelSpring.h"
#include "PanelTheme.h"
#include "PanelTypes.h"

namespace copper::panel {

enum class TextAlign { Left, Center, Right };

struct NotificationRequest {
    std::string id;
    std::string title;
    std::string message;
    Icon icon = Icon::Info;
};

class Notifier {
public:
    virtual ~Notifier() = default;
    virtual void Notify(const NotificationRequest &request) = 0;
};

struct TextFieldState {
    bool focused = false;
    float blink = 0.0f;
    std::uint64_t lastFrame = 0;
    Rect rect;
};

struct ScrollState {
    float offset = 0.0f;
    float velocity = 0.0f;
    float dragStartOffset = 0.0f;
    float dragStartY = 0.0f;
    bool dragging = false;
    std::uint64_t lastFrame = 0;
};

class Ui {
public:
    Ui(Renderer &renderer, AlphaAtlas &atlas, Theme &theme, PanelPrefs &prefs, Registry &registry, InputRouter &input);

    void SetNotifier(Notifier *notifier) { mNotifier = notifier; }

    void BeginFrame(const Metrics &metrics, float deltaSeconds, std::int64_t nowNanos);
    void EndFrame();

    // ---- identity -----------------------------------------------------
    void PushScope(std::string_view scope);
    void PopScope();
    [[nodiscard]] std::uint64_t Id(std::string_view label) const;

    // ---- animation ----------------------------------------------------
    Spring &SpringFor(std::uint64_t id, const SpringPreset &preset, float initial = 0.0f);
    float Animate(std::uint64_t id, float target, const SpringPreset &preset);

    // ---- presentation -------------------------------------------------
    // These affect emitted visuals only: layout, clips and input use the original rectangles.
    class PaintScope {
    public:
        PaintScope(Ui &ui, Vec2 pivot, float scale, Vec2 offset, float opacity);
        ~PaintScope();
        PaintScope(const PaintScope &) = delete;
        PaintScope &operator=(const PaintScope &) = delete;

    private:
        Ui &mUi;
        Vec2 mOffset;
        float mScale;
        float mOpacity;
    };

    void SetInteractive(bool enabled) { mInteractive = enabled; }
    void CancelPointerCapture();

    // ---- input --------------------------------------------------------
    [[nodiscard]] const Pointer &PointerState() const;
    [[nodiscard]] const std::vector<KeyEvent> &Keys() const;
    [[nodiscard]] bool Clicked(const Rect &rect, std::uint64_t id);
    [[nodiscard]] bool PressedInside(const Rect &rect, std::uint64_t id);
    /** Claims the current press for [id]; true while this widget owns the pointer. */
    [[nodiscard]] bool Claim(const Rect &rect, std::uint64_t id);
    [[nodiscard]] bool Owns(std::uint64_t id) const { return mInteractive && mActiveId == id; }
    [[nodiscard]] bool Dragging(std::uint64_t id) const { return Owns(id) && PointerState().down; }
    [[nodiscard]] bool LongPressed(const Rect &rect, std::uint64_t id);
    /** 0..1 spring that follows "this widget is being pressed". */
    [[nodiscard]] float PressAmount(std::uint64_t id, const Rect &rect);
    void AddRegion(const Rect &rect);
    [[nodiscard]] const std::vector<Rect> &Regions() const { return mRegions; }

    // ---- text and icons ----------------------------------------------
    int FontHandle(const std::string &fontId, int weight);
    [[nodiscard]] float MeasureText(std::string_view text, float sizeSp, int weight = 400, int fontHandle = 0);
    void DrawText(std::string_view text, float x, float baselineY, float sizeSp, const Color &color, int weight = 400,
                  TextAlign align = TextAlign::Left, int fontHandle = 0);
    /** Pixel-sized variants used by the HUD layer, which receives sizes in pixels. */
    [[nodiscard]] float MeasureTextPx(std::string_view text, float sizePx, int weight = 400, int fontHandle = 0);
    void DrawTextPx(std::string_view text, float x, float baselineY, float sizePx, const Color &color, int weight = 400,
                    TextAlign align = TextAlign::Left, int fontHandle = 0);
    /** Draws text vertically centered inside [box], truncating with an ellipsis. */
    void DrawTextInBox(std::string_view text, const Rect &box, float sizeSp, const Color &color, int weight = 400,
                       TextAlign align = TextAlign::Left, int fontHandle = 0);
    void DrawIcon(Icon icon, const Rect &rect, const Color &color);

    // ---- shapes -------------------------------------------------------
    void FillRounded(const Rect &rect, float radius, const Color &color);
    void StrokeRounded(const Rect &rect, float radius, const Color &color, float width);
    void FillShadowed(const Rect &rect, float radius, const Color &fill, const Shadow &shadow);
    void DrawLine(const Vec2 &from, const Vec2 &to, const Color &color, float width);
    void DrawTriangle(const Vec2 &a, const Vec2 &b, const Vec2 &c, const Color &color);

    // ---- widgets ------------------------------------------------------
    bool Button(const Rect &rect, std::uint64_t id, std::string_view label, Icon icon, const Color &fill,
                const Color &labelColor, float radius, float sizeSp = 13.0f, bool enabled = true);
    bool IconButton(const Rect &rect, std::uint64_t id, Icon icon, const Color &tint, float radius,
                    const Color &fill = Color{}, bool enabled = true);
    bool Toggle(const Rect &rect, std::uint64_t id, bool *value, const Tokens &tokens);
    bool Slider(const Rect &rect, std::uint64_t id, float value, float min, float max, float step, float *out,
                const Tokens &tokens);
    bool Chip(const Rect &rect, std::uint64_t id, std::string_view label, bool selected, const Tokens &tokens,
              float sizeSp = 12.0f);
    bool Segmented(const Rect &rect, std::uint64_t id, const std::vector<std::string> &options, int selected,
                   int *out, const Tokens &tokens);
    bool TextField(const Rect &rect, std::uint64_t id, std::string *text, std::string_view placeholder, bool multiline,
                   const Tokens &tokens, Icon leadingIcon = Icon::Count);
    [[nodiscard]] Rect ScrollContent(const Rect &view) const;
    void PushContentClip(const Rect &rect);
    void PopContentClip();
    [[nodiscard]] bool Hit(const Rect &rect, const Vec2 &point) const;
    bool ScrollArea(const Rect &view, std::uint64_t id, float contentHeight, float *offset);
    void DrawScrollbar(const Rect &view, float offset, float contentHeight, const Tokens &tokens);
    bool Swatch(const Rect &rect, std::uint64_t id, std::uint32_t argb, bool selected, const Tokens &tokens);
    bool KeybindButton(const Rect &rect, std::uint64_t id, std::string_view label, bool capturing, const Tokens &tokens);

    // ---- focus and capture -------------------------------------------
    [[nodiscard]] bool HasTextFocus() const { return mFocusedField != 0; }
    void ClearTextFocus();
    void SetKeyCapture(bool enabled) { mKeyCapture = enabled; }
    [[nodiscard]] bool KeyCapture() const { return mKeyCapture; }

    // ---- notifications ------------------------------------------------
    void Notify(const std::string &id, std::string_view title, std::string_view message, Icon icon);

    [[nodiscard]] const Metrics &GetMetrics() const { return mMetrics; }
    [[nodiscard]] Renderer &GetRenderer() { return mRenderer; }
    [[nodiscard]] AlphaAtlas &GetAtlas() { return mAtlas; }
    [[nodiscard]] Theme &GetTheme() { return mTheme; }
    [[nodiscard]] PanelPrefs &GetPrefs() { return mPrefs; }
    [[nodiscard]] Registry &GetRegistry() { return mRegistry; }
    [[nodiscard]] std::uint64_t Frame() const { return mFrame; }

private:
    struct SpringSlot {
        Spring spring;
        std::uint64_t lastFrame = 0;
    };

    [[nodiscard]] Vec2 PaintPoint(const Vec2 &point) const;
    [[nodiscard]] Rect PaintRect(const Rect &rect) const;
    int ResolveFont(int fontHandle, int weight);
    void ApplyTextEvents(std::string *text);
    const std::string &FitText(std::string_view text, float maxWidth, float sizeSp, int weight, int fontHandle);
    void HandlePress(const Rect &rect, std::uint64_t id);

    Renderer &mRenderer;
    AlphaAtlas &mAtlas;
    Theme &mTheme;
    PanelPrefs &mPrefs;
    Registry &mRegistry;
    InputRouter &mInput;
    Notifier *mNotifier = nullptr;

    Metrics mMetrics;
    float mDelta = 0.0f;
    std::int64_t mNowNanos = 0;
    std::uint64_t mFrame = 0;

    std::vector<std::string> mScopes;
    std::vector<Rect> mRegions;
    std::vector<Rect> mContentClips;
    std::unordered_map<std::uint64_t, SpringSlot> mSprings;
    std::unordered_map<std::uint64_t, TextFieldState> mFields;
    std::unordered_map<std::uint64_t, ScrollState> mScrolls;
    std::unordered_map<std::string, int> mFontHandles;

    std::uint64_t mActiveId = 0;
    std::uint64_t mLongPressId = 0;
    std::uint64_t mFocusedField = 0;
    Rect mFocusedFieldRect;
    std::uint64_t mScrollActiveId = 0;
    Vec2 mPaintOffset;
    float mPaintScale = 1.0f;
    float mPaintOpacity = 1.0f;
    bool mInteractive = true;
    bool mSuppressClicks = false;
    bool mKeyCapture = false;
    std::string mFitBuffer;
};

} // namespace copper::panel
