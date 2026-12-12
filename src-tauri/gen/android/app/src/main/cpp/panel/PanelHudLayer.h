// In-game overlay layer: HUD draw commands, external mod buttons, the floating
// menu button and the notification stack.
//
// This is everything the panel renders *outside* its own shell. It runs before
// the shell every frame so HUD content sits underneath the panel, and it owns
// the input for the floating button and the external buttons.

#pragma once

#include <string>
#include <unordered_map>
#include <vector>

#include "PanelAtlas.h"
#include "PanelRegistry.h"
#include "PanelSpring.h"
#include "PanelUi.h"

namespace copper::panel {

/** Resolves mod font ids to platform typefaces, writing the bytes to disk once. */
class FontProvider {
public:
    void SetCacheDirectory(std::string directory);
    /** Returns a font handle usable with `Ui::DrawText`. */
    int Handle(Ui &ui, Registry &registry, const std::string &fontId, int weight);

private:
    std::string mCacheDirectory;
    std::unordered_map<std::string, bool> mResolved;
};

struct CommandBounds {
    std::size_t index = 0;
    std::string moduleId;
    Rect bounds;
    bool draggable = false;
};

struct ExternalButtonState {
    bool active = false;
    bool pressed = false;
    bool dragging = false;
    bool positionResolved = false;
    bool iconResolved = false;
    bool hasIcon = false;
    bool wasVisible = false;
    GLuint iconTexture = 0;
    GLuint activeIconTexture = 0;
    std::string label;
    Vec2 position;
    Vec2 dragOffset;
    Spring press;
};

struct NotificationItem {
    std::string id;
    std::string title;
    std::string message;
    Icon icon = Icon::Info;
    int position = 5;
    float age = 0.0f;
    float duration = 2.5f;
    bool closing = false;
    Spring appear;
};

class Notifications : public Notifier {
public:
    void Notify(const NotificationRequest &request) override;
    void Update(float deltaSeconds, const PanelPrefs &prefs);
    void Draw(Ui &ui, const PanelPrefs &prefs, const Metrics &metrics);
    [[nodiscard]] bool Active() const { return !mItems.empty(); }
    void Clear() { mItems.clear(); }

private:
    std::vector<NotificationItem> mItems;
};

class HudLayer {
public:
    HudLayer(Ui &ui, Registry &registry, ImageStore &images, PanelPrefs &prefs);

    /** Handles floating button / external button input. Returns true when a menu open was requested. */
    bool Update(const Metrics &metrics, bool panelOpen, bool editorMode, bool hudVisible);

    void DrawCommands(const Metrics &metrics, std::vector<CommandBounds> *bounds);
    void DrawExternalButtons(const Metrics &metrics);
    void DrawFloatingButton(const Metrics &metrics);

    [[nodiscard]] bool FloatingVisible(bool editorMode) const;
    [[nodiscard]] Rect FloatingRect(const Metrics &metrics) const;
    [[nodiscard]] Notifications &GetNotifications() { return mNotifications; }
    [[nodiscard]] const Notifications &GetNotifications() const { return mNotifications; }
    [[nodiscard]] FontProvider &GetFonts() { return mFonts; }

    /** True when at least one external button or the floating button is on screen. */
    [[nodiscard]] bool HasOverlayContent() const;

    /** Appends the interactive rects of visible external buttons (main-thread hit test). */
    void AppendRegions(const Metrics &metrics, std::vector<Rect> &out) const;

    void ResetState();
    void InvalidateIconTextures();

private:
    struct FloatingState {
        Vec2 position{-1.0f, -1.0f};
        bool dragging = false;
        bool moved = false;
        float downTime = 0.0f;
        Vec2 dragOffset;
        Spring press;
        Spring scale;
    };

    ExternalButtonState &StateFor(const ButtonEntry &entry);
    Rect ButtonRect(const ButtonEntry &entry, const ExternalButtonState &state, const Metrics &metrics) const;
    void ResolveIcon(const ButtonEntry &entry, ExternalButtonState &state, float sizePx);
    void SendKey(const ButtonEntry &entry, bool down);

    Ui &mUi;
    Registry &mRegistry;
    ImageStore &mImages;
    PanelPrefs &mPrefs;

    std::unordered_map<std::string, ExternalButtonState> mButtons;
    FloatingState mFloating;
    Notifications mNotifications;
    FontProvider mFonts;
    std::vector<CommandBounds> mScratchBounds;
};

/** Resolves the HUD sentinel coordinates used by mod draw commands. */
float ResolveHudCoordinate(float value, float extent, float centre);

} // namespace copper::panel
