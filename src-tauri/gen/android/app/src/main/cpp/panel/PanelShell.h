// Panel shell.
//
// Owns the whole in-game UI stack except the GL objects: preferences, theme,
// the immediate-mode context, the HUD overlay layer and the three views. The
// overlay host only decides *when* to draw; the shell decides *what* is drawn
// and publishes the interactive regions the main thread uses for hit testing.
//
// Layout: a light glass window floating over the game, a compact 44dp title
// bar, a narrow icon + label sidebar and a dark glass content area. The HUD
// editor replaces the window with a full-screen overlay.

#pragma once

#include <cstdint>
#include <string>

#include "PanelAtlas.h"
#include "PanelBatch.h"
#include "PanelGlass.h"
#include "PanelHudLayer.h"
#include "PanelInput.h"
#include "PanelPrefs.h"
#include "PanelRegistry.h"
#include "PanelTheme.h"
#include "PanelUi.h"
#include "PanelViews.h"

namespace copper::panel {

class PanelShell {
public:
    PanelShell(Renderer &renderer, AlphaAtlas &atlas, ImageStore &images, InputRouter &input);
    // `renderer`, `atlas` and `images` are forwarded to the immediate-mode
    // context and the HUD layer, so the shell keeps no references of its own.
    ~PanelShell();

    PanelShell(const PanelShell &) = delete;
    PanelShell &operator=(const PanelShell &) = delete;

    /** Loads preferences and wires the store. Call once the files dir is known. */
    void Initialize(const std::string &filesDirectory);
    void Shutdown();

    void SetSystemDark(bool dark);
    /** Applies the latest captured backdrop luminance before the current frame is drawn. */
    void SetBackdropLuma(float luma);

    // ---- frame --------------------------------------------------------
    /** Consumes queued input, syncs the registry and ticks animations. */
    void BeginFrame(const Metrics &metrics, float deltaSeconds, std::int64_t nowNanos, bool hudVisible);
    /** Draws HUD commands, external buttons and the floating button. */
    void DrawHud(bool hudVisible);
    /** Draws the dim layer and the panel window (or the HUD editor). */
    void Draw();
    /** Draws the notification stack above everything else. */
    void DrawNotifications();
    void EndFrame();

    // ---- state --------------------------------------------------------
    void Open();
    void Close();
    void Toggle();
    /** Handles the menu key / BACK request from the input router. */
    void HandleMenuRequest();

    [[nodiscard]] bool IsOpen() const { return mOpen; }
    [[nodiscard]] bool IsEditorActive() const { return mEditorActive; }
    /** True when anything (floating button, notifications, panel) is on screen. */
    [[nodiscard]] bool HasVisibleContent() const;
    /** True when glass is drawn this frame and the backdrop must be captured. */
    [[nodiscard]] bool NeedsBackdrop() const;

    [[nodiscard]] Ui &GetUi() { return mUi; }
    [[nodiscard]] Registry &GetRegistry() { return mRegistry; }
    [[nodiscard]] HudLayer &GetHud() { return mHud; }
    [[nodiscard]] PanelPrefs &GetPrefs() { return mPrefs; }
    [[nodiscard]] InputRouter &GetInput() { return mInput; }

private:
    enum class Section { Modules = 0, HudEditor = 1, Settings = 2 };

    void DrawShell(const Rect &shell);
    void DrawSidebar(const Rect &rect, const Metrics &metrics);
    void DrawEditor(const Metrics &metrics);
    void HandleShellDrag(const Rect &shell, const Metrics &metrics);
    void HandleShellResize(const Rect &shell, const Metrics &metrics);

    [[nodiscard]] Rect ComputeShellRect(const Metrics &metrics) const;
    [[nodiscard]] float RemainingWidth(const Metrics &metrics, float shellWidth) const;
    [[nodiscard]] float RemainingHeight(const Metrics &metrics, float shellHeight) const;

    void EnterEditor();
    void ExitEditor();
    void NotifyLayoutChanged();

    InputRouter &mInput;

    Registry mRegistry;
    PanelPrefs mPrefs;
    PrefsStore mStore;
    Theme mTheme;
    Ui mUi;
    HudLayer mHud;

    ModulesViewState mModulesState;
    SettingsViewState mSettingsState;
    HudEditorViewState mEditorState;

    bool mOpen = false;
    bool mEditorActive = false;
    bool mMenuRequest = false;
    bool mSystemDark = true;
    float mBackdropLuma = -1.0f;
    Section mSection = Section::Modules;

    bool mShellDragging = false;
    Vec2 mShellDragPointer;
    Vec2 mShellDragOrigin;
    bool mShellResizing = false;
    Vec2 mShellResizePointer;
    Vec2 mShellResizeOrigin;
    float mShellResizeStartWidth = 0.0f;
    float mShellResizeStartHeight = 0.0f;
    bool mShellGeometryDirty = false;
    Spring mVisibility{springs::kPanel};
    Spring mPageReveal{springs::kSection, 1.0f};
    float mDelta = 0.0f;
    /** Snapshot of `prefs.enabled`: the switch takes effect on the next launch. */
    bool mEnabledForSession = true;

    Metrics mUiMetrics;
};

} // namespace copper::panel
