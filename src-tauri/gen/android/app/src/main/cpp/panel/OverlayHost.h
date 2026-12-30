// Overlay host: the EGL present hook and the render-thread frame loop.
//
// The panel shares the game's EGL context and window surface. We inline-hook
// `eglSwapBuffers` (and the KHR damage variant) so the panel is drawn into the
// back buffer right before the frame is presented. When nothing needs to be on
// screen the hook only performs a surface query and returns, so the panel costs
// nothing while idle.
//
// Threading: the game calls the hook on its render thread. Activity events
// (metrics, theme, open/close requests) arrive on the main thread and are
// published through atomics; the render thread consumes them.

#pragma once

#include <EGL/egl.h>
#include <jni.h>

#include <atomic>
#include <cstdint>
#include <memory>
#include <mutex>
#include <optional>
#include <vector>
#include <string>

#include "PanelAtlas.h"
#include "PanelBatch.h"
#include "PanelInput.h"
#include "PanelShell.h"

namespace copper::panel {

class OverlayHost {
public:
    static OverlayHost &Instance();

    /** Installs the EGL hook and loads preferences. Safe to call once per process. */
    bool Initialize(JNIEnv *env, jobject activity, const std::string &filesDirectory,
                    const std::string &panelDirectory, const std::string &resetId, bool showFloatingEntry);
    void Shutdown();

    void AttachActivity(JNIEnv *env, jobject activity);
    void DetachActivity();

    /** View size in view pixels; used to map touches onto the render surface. */
    void SetViewSize(int width, int height);
    void SetDensity(float density);
    void SetInsets(float left, float top, float right, float bottom);
    void SetSystemDark(bool dark);

    void RequestOpen();
    void RequestClose();
    void RequestToggle();
    [[nodiscard]] bool IsOpen() const;
    [[nodiscard]] bool IsHookInstalled() const { return mHookReady.load(); }
    struct CompatButton {
        std::string id;
        std::string moduleId;
        bool active;
        bool iconVisible;
        bool requested;
        bool moduleEnabled;
    };
    struct CompatSnapshot {
        std::vector<CompatButton> buttons;
        std::map<std::string, Vec2> positions;
        bool editing = false;
    };
    [[nodiscard]] CompatSnapshot GetCompatSnapshot();
    [[nodiscard]] std::optional<Vec2> GetCompatPosition(const std::string &id);
    void QueueCompatButtonCommand(std::string id, int command, int x, int y, float value);

    // ---- input (main thread) -----------------------------------------
    [[nodiscard]] bool ShouldConsumeTouch(TouchAction action, int pointerId, float x, float y);
    void PushTouch(TouchAction action, int pointerId, float x, float y);
    [[nodiscard]] bool ShouldConsumeKey(int keyCode, bool down);
    void PushKey(int keyCode, unsigned int unicode, bool down);
    [[nodiscard]] bool ShouldConsumeText() const;
    void PushText(const std::string &text);

    // ---- forwarding to mods (main thread) ----------------------------
    bool DispatchTouchToMods(TouchAction action, int pointerId, float x, float y);
    bool DispatchKeyToMods(int keyCode, unsigned int unicode, bool down);
    bool DispatchTextToMods(const std::string &text);
    bool DispatchMouseToMods(int button, bool down);

    // ---- render thread -----------------------------------------------
    /** Called from the EGL hook before the original swap. */
    bool OnPresent(EGLDisplay display, EGLSurface surface, EGLint *damage = nullptr);

private:
    OverlayHost() = default;

    bool InstallHooks();
    bool EnsureGl();
    void ForgetGl();
    void ApplyCompatButtonCommands();
    bool HasCompatButtonCommands();
    void PublishCompatSnapshot();
    [[nodiscard]] Vec2 ViewScale() const;

    std::atomic<bool> mHookReady{false};
    std::atomic<bool> mInitialized{false};
    std::atomic<int> mPendingRequest{0}; // 0 none, 1 open, 2 close, 3 toggle
    std::atomic<int> mViewWidth{0};
    std::atomic<int> mViewHeight{0};
    std::atomic<float> mDensity{1.0f};
    std::atomic<float> mInsetLeft{0.0f};
    std::atomic<float> mInsetTop{0.0f};
    std::atomic<float> mInsetRight{0.0f};
    std::atomic<float> mInsetBottom{0.0f};
    std::atomic<bool> mSystemDark{true};

    std::atomic<int> mSurfaceWidth{0};
    std::atomic<int> mSurfaceHeight{0};
    std::atomic<bool> mOpenMirror{false};

    std::mutex mRenderMutex;
    struct CompatButtonCommand {
        std::string id;
        int command;
        int x;
        int y;
        float value;
    };
    std::mutex mCompatMutex;
    CompatSnapshot mCompatSnapshot;
    std::vector<CompatButtonCommand> mCompatCommands;

    // Render-thread owned.
    InputRouter mInput;
    AlphaAtlas mAtlas;
    ImageStore mImages;
    Renderer mRenderer;
    std::unique_ptr<PanelShell> mShell;

    bool mGlReady = false;
    EGLDisplay mGlDisplay = EGL_NO_DISPLAY;
    EGLContext mGlContext = EGL_NO_CONTEXT;
    bool mHasFrame = false;
    std::int64_t mLastFrameNanos = 0;
};

} // namespace copper::panel
