// Panel preferences.
//
// Values are stored as a flat JSON document inside the instance files directory
// (`<files dir>/copper_panel/preferences.json`) so the panel never has to guess
// a path from the game process. Writes are debounced on a worker thread: the
// render thread only marks the document dirty.

#pragma once

#include <condition_variable>
#include <cstdint>
#include <map>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#include "PanelTypes.h"

namespace copper::panel {

struct PanelPrefs {
    /** Master switch. When false the panel renders nothing at all. */
    bool enabled = true;

    // Appearance
    // 玻璃外观：不再有明暗模式切换。文字黑白由背景亮度自动决定，
    // 下面三项是用户唯一可调的外观参数。
    int glassBlur = 60;       // 背景模糊强度，0..100
    int glassBrightness = 100;// 背景亮度：100 保持原样，越小越压深
    // 不透明度：0 时不做背景采样，直接显示深灰底板，用来省性能。
    int glassOpacity = 100;   // 0..100
    int accentSource = 0;     // 0 palette accent, 1 custom accent
    std::uint32_t customAccent = 0xFF737380u;
    int palette = 0;          // 0..8
    int elementRadius = 8;    // dp, 3..14
    int radius = 14;          // dp, 6..22
    int textScale = 100;      // percent, 85..135
    int panelOpacity = 100;   // percent, 70..100

    // Layout
    int width = 100;          // percent of the base shell, 55..100
    int height = 100;         // percent of the base shell, 55..100
    int positionX = 500;      // 0..1000, fraction of the remaining space
    int positionY = 500;
    int dim = 10;             // backdrop dim percent, 0..60
    bool compactMode = false;

    // Floating button
    int buttonSize = 53;      // dp, 32..76
    int buttonShape = 1;      // 0 rounded, 1 circle, 2 minimal
    int floatingOpacity = 100; // percent, 0..100
    bool pauseMenuOnly = false;

    // Notifications
    int notificationPosition = 5;  // 0 TL, 1 TC, 2 TR, 3 BL, 4 BC, 5 BR
    int notificationDuration = 2500; // ms, 1000..6000
    int notificationLimit = 3;      // 1..4
    bool notificationProgress = true;
    bool notificationCompact = false;
    bool notificationDisabled = false;

    // Controls
    int menuKeybind = 46;     // Android KEYCODE_M; 0 = unbound
    int settingsPage = 0;     // 0..4

    // Collections
    std::vector<std::string> favorites;
    std::map<std::string, Vec2> buttonPositions;
    Vec2 floatingPosition{-1.0f, -1.0f};

    [[nodiscard]] bool IsFavorite(const std::string &moduleId) const;
    void ToggleFavorite(const std::string &moduleId);

    /** Restores every appearance value to its default. */
    void ResetAppearance();
    /** Restores panel size and position. */
    void ResetLayout();

    void ClampValues();
};

/** Thread-safe preference store with debounced background writes. */
class PrefsStore {
public:
    PrefsStore() = default;
    ~PrefsStore();

    void Start(const std::string &path);
    void Stop();

    /** Returns a copy; the panel keeps its own working copy in the shell. */
    [[nodiscard]] PanelPrefs Load() const;
    void Store(const PanelPrefs &prefs);

    /** Blocks until a pending write has been flushed; used before process exit. */
    void FlushNow();

private:
    void WorkerLoop();

    mutable std::mutex mMutex;
    std::condition_variable mWake;
    PanelPrefs mPrefs;
    std::string mPath;
    bool mRunning = false;
    bool mDirty = false;
    bool mFlushing = false;
    unsigned long long mGeneration = 0;
    std::thread mThread;
};

/** Reads a preference document without any store machinery (used by tests). */
bool ParsePrefs(const std::string &text, PanelPrefs &out);
std::string SerializePrefs(const PanelPrefs &prefs);

} // namespace copper::panel
