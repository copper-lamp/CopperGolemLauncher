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
#include <string>

#include "PanelAtlas.h"
#include "PanelBatch.h"
#include "PanelGlass.h"
#include "PanelInput.h"
#include "PanelShell.h"

namespace copper::panel {

class OverlayHost {
public:
    static OverlayHost &Instance();

    /** Installs the EGL hook and loads preferences. Safe to call once per process. */
    bool Initialize(JNIEnv *env, jobject activity, const std::string &filesDirectory);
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
    void OnPresent(EGLDisplay display, EGLSurface surface);

private:
    OverlayHost() = default;

    bool InstallHooks();
    bool EnsureGl();
    void RenderFrame(int width, int height, bool hudVisible);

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

    // Render-thread owned.
    InputRouter mInput;
    AlphaAtlas mAtlas;
    ImageStore mImages;
    Renderer mRenderer;
    GlassBackdrop mBackdrop;
    std::unique_ptr<PanelShell> mShell;

    bool mGlReady = false;
    bool mFirstPresentLogged = false;
    bool mHasFrame = false;
    std::int64_t mLastFrameNanos = 0;
    std::int64_t mLastPresentNanos = 0;
};

} // namespace copper::panel
