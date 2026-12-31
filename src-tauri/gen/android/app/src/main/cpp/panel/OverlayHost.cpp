// Overlay host implementation: EGL present hook + render-thread frame.

#include "OverlayHost.h"
#include "PanelGl.h"

#include <algorithm>
#include <chrono>
#include <dlfcn.h>

#include "pl/Input.hpp"
#include "pl/memory/Hook.hpp"
#include "pl/runtime/GameHooks.h"
#include "pl/runtime/InputBridge.h"
#include "pl/runtime/JavaRuntime.h"
#include "pl/runtime/ModMenuBridge.h"

#include "PanelJni.h"
#include "PanelLog.h"

namespace copper::panel {

namespace {

using SwapBuffersFn = EGLBoolean (*)(EGLDisplay, EGLSurface);
using SwapBuffersWithDamageFn = EGLBoolean (*)(EGLDisplay, EGLSurface, EGLint *, EGLint);

// Preloader updates these slots when another detour joins or leaves the chain.
// Keep them alive for the whole game process, including Activity recreation.
pl::memory::FuncPtr g_swapBuffers = nullptr;
pl::memory::FuncPtr g_swapBuffersWithDamage = nullptr;
pl::memory::FuncPtr g_swapBuffersWithDamageExt = nullptr;
thread_local bool g_insideSwap = false;

struct SwapScope {
    SwapScope() { g_insideSwap = true; }
    ~SwapScope() { g_insideSwap = false; }
};

std::int64_t NowNanos() {
    return std::chrono::duration_cast<std::chrono::nanoseconds>(std::chrono::steady_clock::now().time_since_epoch())
        .count();
}

void *ResolveEglSymbol(void *egl, const char *name) {
    if (auto *symbol = dlsym(RTLD_DEFAULT, name)) return symbol;
    return egl == nullptr ? nullptr : dlsym(egl, name);
}

template <typename Fn> bool InstallPresentHook(void *target, Fn detour, pl::memory::FuncPtr &next) {
    if (next != nullptr) return true;
    return target != nullptr &&
           pl::memory::hook(target, reinterpret_cast<pl::memory::FuncPtr>(detour), &next,
                            pl::memory::HookPriority::Low) == 0 &&
           next != nullptr;
}

EGLBoolean HookSwapBuffers(EGLDisplay display, EGLSurface surface) {
    const auto next = reinterpret_cast<SwapBuffersFn>(g_swapBuffers);
    if (next == nullptr) return EGL_FALSE;
    if (g_insideSwap) return next(display, surface);
    SwapScope scope;
    OverlayHost::Instance().OnPresent(display, surface);
    return next(display, surface);
}

EGLBoolean SwapWithDamage(SwapBuffersWithDamageFn original, EGLDisplay display, EGLSurface surface, EGLint *rects,
                          EGLint count) {
    if (original == nullptr) return EGL_FALSE;
    if (g_insideSwap) return original(display, surface, rects, count);
    SwapScope scope;
    EGLint fullDamage[4];
    if (OverlayHost::Instance().OnPresent(display, surface, fullDamage)) {
        return original(display, surface, fullDamage, 1);
    }
    return original(display, surface, rects, count);
}

EGLBoolean HookSwapBuffersWithDamage(EGLDisplay display, EGLSurface surface, EGLint *rects, EGLint count) {
    return SwapWithDamage(reinterpret_cast<SwapBuffersWithDamageFn>(g_swapBuffersWithDamage), display, surface, rects, count);
}

EGLBoolean HookSwapBuffersWithDamageExt(EGLDisplay display, EGLSurface surface, EGLint *rects, EGLint count) {
    return SwapWithDamage(reinterpret_cast<SwapBuffersWithDamageFn>(g_swapBuffersWithDamageExt), display, surface, rects, count);
}

} // namespace

OverlayHost &OverlayHost::Instance() {
    static OverlayHost host;
    return host;
}

bool OverlayHost::Initialize(JNIEnv *env, jobject activity, const std::string &filesDirectory,
                             const std::string &panelDirectory, const std::string &resetId, bool showFloatingEntry) {
    if (mInitialized.load(std::memory_order_acquire)) {
        return true;
    }

    std::lock_guard<std::mutex> lock(mRenderMutex);
    if (mInitialized.load(std::memory_order_acquire)) {
        return true;
    }

    if (env != nullptr) {
        JavaVM *vm = nullptr;
        if (env->GetJavaVM(&vm) == JNI_OK && vm != nullptr) {
            Jni::SetJavaVm(vm);
            pl::runtime::SetJavaVm(vm);
        }
    }
    log::SetLogFile((filesDirectory + "/logs/inject.log").c_str());

    mShell = std::make_unique<PanelShell>(mRenderer, mAtlas, mImages, mInput);
    mShell->Initialize(panelDirectory, filesDirectory + "/copper_panel/preferences.json", resetId, showFloatingEntry);
    PublishCompatSnapshot();

    if (env != nullptr && activity != nullptr) {
        AttachActivity(env, activity);
    }

    mInitialized.store(true, std::memory_order_release);
    const bool hooked = InstallHooks();
    mHookReady.store(hooked, std::memory_order_release);
    if (!hooked) {
        log::Error("eglSwapBuffers hook failed; the in-game panel will not render");
    } else {
        log::Info("eglSwapBuffers hook installed");
    }
    return true;
}

void OverlayHost::Shutdown() {
    std::lock_guard<std::mutex> lock(mRenderMutex);
    if (!mInitialized.exchange(false, std::memory_order_acq_rel)) {
        return;
    }
    mHookReady.store(false, std::memory_order_release);
    if (mShell) {
        mShell->Shutdown();
        mShell.reset();
    }
    ForgetGl();
    mInput.Clear();
    {
        std::lock_guard<std::mutex> compatLock(mCompatMutex);
        mCompatCommands.clear();
        mCompatSnapshot = {};
    }
    log::Info("overlay host shut down");
}

void OverlayHost::AttachActivity(JNIEnv *env, jobject activity) {
    if (env == nullptr || activity == nullptr) {
        return;
    }
    JavaVM *vm = nullptr;
    if (env->GetJavaVM(&vm) == JNI_OK && vm != nullptr) {
        Jni::SetJavaVm(vm);
        pl::runtime::SetJavaVm(vm);
    }
    Jni::SetActivity(env, activity);
    pl::runtime::SetActivity(env, activity);
    log::Info("panel activity attached");
}

void OverlayHost::DetachActivity() {
    JNIEnv *env = Jni::Env();
    if (env != nullptr) {
        pl::runtime::ClearActivity(env);
    }
    Jni::ClearActivity();
    log::Info("panel activity detached");
}

void OverlayHost::SetViewSize(int width, int height) {
    mViewWidth.store(width > 0 ? width : 0, std::memory_order_relaxed);
    mViewHeight.store(height > 0 ? height : 0, std::memory_order_relaxed);
}

void OverlayHost::SetDensity(float density) { mDensity.store(density > 0.0f ? density : 1.0f); }

void OverlayHost::SetInsets(float left, float top, float right, float bottom) {
    mInsetLeft.store(left);
    mInsetTop.store(top);
    mInsetRight.store(right);
    mInsetBottom.store(bottom);
}

void OverlayHost::SetSystemDark(bool dark) { mSystemDark.store(dark); }

void OverlayHost::RequestOpen() { mPendingRequest.store(1); }
void OverlayHost::RequestClose() { mPendingRequest.store(2); }
void OverlayHost::RequestToggle() { mPendingRequest.store(3); }

bool OverlayHost::IsOpen() const { return mOpenMirror.load(std::memory_order_acquire); }

OverlayHost::CompatSnapshot OverlayHost::GetCompatSnapshot() {
    std::lock_guard<std::mutex> lock(mCompatMutex);
    auto snapshot = mCompatSnapshot;
    for (const auto &command : mCompatCommands) {
        if (command.command != 0) continue;
        for (auto &button : snapshot.buttons) {
            if (button.moduleId == command.id) button.requested = command.x != 0;
        }
    }
    return snapshot;
}

Vec2 OverlayHost::ViewScale() const {
    const int viewWidth = mViewWidth.load();
    const int viewHeight = mViewHeight.load();
    const int width = mSurfaceWidth.load();
    const int height = mSurfaceHeight.load();
    return {width > 0 && viewWidth > 0 ? static_cast<float>(width) / viewWidth : 1.0f,
            height > 0 && viewHeight > 0 ? static_cast<float>(height) / viewHeight : 1.0f};
}

std::optional<Vec2> OverlayHost::GetCompatPosition(const std::string &id) {
    std::lock_guard<std::mutex> lock(mCompatMutex);
    for (const auto &command : mCompatCommands) {
        if (command.command == 1 && command.id == id) {
            return Vec2{static_cast<float>(command.x), static_cast<float>(command.y)};
        }
    }
    const auto position = mCompatSnapshot.positions.find(id);
    if (position == mCompatSnapshot.positions.end()) return std::nullopt;
    const auto scale = ViewScale();
    return Vec2{position->second.x / scale.x, position->second.y / scale.y};
}

void OverlayHost::QueueCompatButtonCommand(std::string id, int command, int x, int y, float value) {
    if (id.empty() || id.size() > 512 || command < 0 || command > 5) return;
    std::lock_guard<std::mutex> lock(mCompatMutex);
    if (command != 4) {
        for (auto &queued : mCompatCommands) {
            if (queued.id == id && queued.command == command) {
                queued = {std::move(id), command, x, y, value};
                return;
            }
        }
    }
    if (mCompatCommands.size() < 256) {
        mCompatCommands.push_back({std::move(id), command, x, y, value});
    }
}

bool OverlayHost::HasCompatButtonCommands() {
    std::lock_guard<std::mutex> lock(mCompatMutex);
    return !mCompatCommands.empty();
}

void OverlayHost::ApplyCompatButtonCommands() {
    std::vector<CompatButtonCommand> commands;
    {
        std::lock_guard<std::mutex> lock(mCompatMutex);
        commands.swap(mCompatCommands);
    }
    if (commands.empty()) return;
    mShell->GetRegistry().Sync(false);
    auto &hud = mShell->GetHud();
    bool positionChanged = false;
    for (const auto &command : commands) {
        if (command.command == 0) {
            hud.SetModuleButtonsVisible(command.id, command.x != 0);
        } else if (command.command == 1) {
            const auto scale = ViewScale();
            const Vec2 position{command.x * scale.x, command.y * scale.y};
            positionChanged |= hud.SetCompatPosition(command.id, position);
        } else if (command.command == 5) {
            mShell->GetRegistry().SetModuleEnabled(command.id, command.x != 0);
        } else {
            hud.ApplyButtonCommand(command.id, command.command, command.x, command.value);
        }
    }
    if (positionChanged) mShell->NotifyLayoutChanged();
}

void OverlayHost::PublishCompatSnapshot() {
    std::lock_guard<std::mutex> lock(mCompatMutex);
    const auto &hud = mShell->GetHud();
    mCompatSnapshot.buttons.clear();
    for (const auto &button : mShell->GetRegistry().Buttons()) {
        const auto *state = hud.FindButton(button.id);
        mCompatSnapshot.buttons.push_back({button.id, button.moduleId, state != nullptr && state->active,
                                           state != nullptr && state->iconResolved ? state->hasIcon : button.hasIcon,
                                           hud.ButtonRequested(button), button.moduleEnabled});
    }
    mCompatSnapshot.positions = mShell->GetPrefs().buttonPositions;
    mCompatSnapshot.editing = mShell->IsEditorActive();
}

bool OverlayHost::ShouldConsumeTouch(TouchAction action, int pointerId, float x, float y) {
    return mInput.ShouldConsumeTouch(action, pointerId, x, y);
}

void OverlayHost::PushTouch(TouchAction action, int pointerId, float x, float y) {
    mInput.PushTouch(action, pointerId, x, y);
}

bool OverlayHost::ShouldConsumeKey(int keyCode, bool down) { return mInput.ShouldConsumeKey(keyCode, down); }

void OverlayHost::PushKey(int keyCode, unsigned int unicode, bool down) { mInput.PushKey(keyCode, unicode, down); }

bool OverlayHost::ShouldConsumeText() const { return mInput.TextFocusPublished(); }

void OverlayHost::PushText(const std::string &text) { mInput.PushText(text); }

bool OverlayHost::DispatchTouchToMods(TouchAction action, int pointerId, float x, float y) {
    const int surfaceW = mSurfaceWidth.load();
    const int surfaceH = mSurfaceHeight.load();
    const int viewW = mViewWidth.load();
    const int viewH = mViewHeight.load();
    const float scaleX = (surfaceW > 0 && viewW > 0) ? static_cast<float>(surfaceW) / static_cast<float>(viewW) : 1.0f;
    const float scaleY = (surfaceH > 0 && viewH > 0) ? static_cast<float>(surfaceH) / static_cast<float>(viewH) : 1.0f;
    return pl::runtime::DispatchTouch(static_cast<int>(action), pointerId, x * scaleX, y * scaleY);
}

bool OverlayHost::DispatchKeyToMods(int keyCode, unsigned int unicode, bool down) {
    return pl::runtime::DispatchKeyEvent(keyCode, unicode, down);
}

bool OverlayHost::DispatchTextToMods(const std::string &text) { return pl::runtime::DispatchTextInput(text); }

bool OverlayHost::DispatchMouseToMods(int button, bool down) { return pl::runtime::DispatchMouse(button, down); }

bool OverlayHost::InstallHooks() {
    // Resolve the same public EGL targets as native mods and register with the
    // same Preloader chain. A direct Gloss hook would patch a prologue that a
    // mod like Playback may already own, instead of chaining our detour.
    void *egl = dlopen("libEGL.so", RTLD_NOW | RTLD_NOLOAD);
    auto *swap = ResolveEglSymbol(egl, "eglSwapBuffers");
    auto *khr = ResolveEglSymbol(egl, "eglSwapBuffersWithDamageKHR");
    auto *ext = ResolveEglSymbol(egl, "eglSwapBuffersWithDamageEXT");
    if (egl != nullptr) dlclose(egl);

    const bool hooked = InstallPresentHook(swap, &HookSwapBuffers, g_swapBuffers);
    if (hooked && khr != swap && InstallPresentHook(khr, &HookSwapBuffersWithDamage, g_swapBuffersWithDamage)) {
        log::Info("eglSwapBuffersWithDamageKHR hook installed");
    }
    if (hooked && ext != swap && ext != khr &&
        InstallPresentHook(ext, &HookSwapBuffersWithDamageExt, g_swapBuffersWithDamageExt)) {
        log::Info("eglSwapBuffersWithDamageEXT hook installed");
    }
    return hooked;
}

void OverlayHost::ForgetGl() {
    // No glDelete here: numeric names from the old context can name live game
    // objects in the new context. EGL owns their lifetime with the old context.
    mRenderer = Renderer{};
    mAtlas = AlphaAtlas{};
    mImages = ImageStore{};
    if (mShell) mShell->GetHud().InvalidateIconTextures();
    mGlReady = false;
    mGlDisplay = EGL_NO_DISPLAY;
    mGlContext = EGL_NO_CONTEXT;
    mHasFrame = false;
}

bool OverlayHost::EnsureGl() {
    if (mGlReady) {
        return true;
    }
    if (!mRenderer.Ensure()) {
        log::Error("panel renderer failed to compile its programs");
        return false;
    }
    if (!mAtlas.Ensure(2048)) {
        log::Error("panel glyph atlas could not be created");
        return false;
    }
    mGlReady = true;
    log::Info("panel GL resources ready");
    return true;
}

bool OverlayHost::OnPresent(EGLDisplay display, EGLSurface surface, EGLint *damage) {
    if (!mHookReady.load(std::memory_order_acquire) || !mInitialized.load(std::memory_order_acquire)) {
        return false;
    }
    if (display == EGL_NO_DISPLAY || surface == EGL_NO_SURFACE) {
        return false;
    }

    // `EGL_SURFACE_TYPE` is a *config* attribute: `eglQuerySurface` only accepts
    // surface attributes and answers EGL_BAD_ATTRIBUTE (EGL_FALSE) for anything
    // else, so the old surface-type probe rejected every frame and the panel
    // never rendered. Only draw into the surface this context actually renders
    // to; the size queries validate the surface itself.
    if (eglGetCurrentSurface(EGL_DRAW) != surface) {
        return false;
    }
    EGLint width = 0;
    EGLint height = 0;
    if (eglQuerySurface(display, surface, EGL_WIDTH, &width) != EGL_TRUE ||
        eglQuerySurface(display, surface, EGL_HEIGHT, &height) != EGL_TRUE) {
        return false;
    }
    if (width <= 0 || height <= 0) {
        return false;
    }
    const EGLContext context = eglGetCurrentContext();
    if (context == EGL_NO_CONTEXT) return false;

    std::lock_guard<std::mutex> lock(mRenderMutex);
    if (!mInitialized.load(std::memory_order_acquire) || !mShell) return false;
    if (mGlDisplay != display || mGlContext != context) {
        EGLint version = 0;
        if (eglQueryContext(display, context, EGL_CONTEXT_CLIENT_VERSION, &version) != EGL_TRUE || version < 3) {
            return false;
        }
        ForgetGl();
        mGlDisplay = display;
        mGlContext = context;
        log::Info("panel present context=%p surface=%p %dx%d", context, surface, width, height);
    }
    mSurfaceWidth.store(width);
    mSurfaceHeight.store(height);

    const int request = mPendingRequest.exchange(0);
    if (request == 1) {
        mShell->Open();
    } else if (request == 2) {
        mShell->Close();
    } else if (request == 3) {
        mShell->Toggle();
    }

    const int viewW = mViewWidth.load();
    const int viewH = mViewHeight.load();
    mInput.SetInputScale(viewW > 0 ? static_cast<float>(width) / static_cast<float>(viewW) : 1.0f,
                         viewH > 0 ? static_cast<float>(height) / static_cast<float>(viewH) : 1.0f);

    const bool hudVisible = pl::runtime::IsHudScreenOpen() && !pl::runtime::IsShowingMenu() &&
                            !pl::runtime::IsPauseMenuOpen();
    const bool idle = !mShell->HasVisibleContent() && !mShell->GetHud().HasOverlayContent() &&
                      !hudVisible && !mInput.HasMenuRequest() && !HasCompatButtonCommands();
    if (idle) {
        return false;
    }

    const std::int64_t now = NowNanos();
    GlState saved;
    SaveGlState(saved);
    glBindBuffer(GL_PIXEL_UNPACK_BUFFER, 0);
    glDisable(GL_RASTERIZER_DISCARD);
    glActiveTexture(GL_TEXTURE0);
    if (!EnsureGl()) {
        RestoreGlState(saved);
        return false;
    }
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glViewport(0, 0, width, height);
    // The game may leave these enabled; none of them apply to a 2D overlay and
    // a leftover depth/stencil test would silently drop our geometry.
    glDisable(GL_DEPTH_TEST);
    glDisable(GL_STENCIL_TEST);
    glDisable(GL_CULL_FACE);
    glDisable(GL_SCISSOR_TEST);

    float delta = 0.0f;
    if (mHasFrame) {
        delta = static_cast<float>(static_cast<double>(now - mLastFrameNanos) / 1e9);
        // The overlay may have been idle for a long time; a huge step would make
        // the springs snap and kill the open animation. Slow motion after a
        // stall is preferable to a jump.
        delta = std::min(delta, 0.1f);
    } else {
        mHasFrame = true;
    }
    mLastFrameNanos = now;

    Metrics metrics;
    metrics.width = width;
    metrics.height = height;
    metrics.density = mDensity.load();
    metrics.insetLeft = mInsetLeft.load();
    metrics.insetTop = mInsetTop.load();
    metrics.insetRight = mInsetRight.load();
    metrics.insetBottom = mInsetBottom.load();
    metrics.textScale = 1.0f;

    pl::runtime::SetHudSurfaceSize(static_cast<float>(width), static_cast<float>(height));

    mShell->SetSystemDark(mSystemDark.load());
    ApplyCompatButtonCommands();
    mShell->BeginFrame(metrics, delta, now, hudVisible);
    mShell->HandleMenuRequest();

    // Draw flat, translucent panel surfaces directly to the EGL back buffer.
    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    glViewport(0, 0, width, height);
    mRenderer.BeginFrame(width, height);
    mAtlas.BeginFrame(64);

    mShell->DrawHud(hudVisible);
    mShell->Draw();
    mShell->DrawNotifications();

    mRenderer.Flush(mAtlas.Texture());
    mShell->EndFrame();
    PublishCompatSnapshot();
    mOpenMirror.store(mShell->IsOpen() || mShell->IsEditorActive(), std::memory_order_release);

    glBindFramebuffer(GL_FRAMEBUFFER, 0);
    RestoreGlState(saved);
    if (damage != nullptr) {
        damage[0] = 0;
        damage[1] = 0;
        damage[2] = width;
        damage[3] = height;
    }
    return true;
}

} // namespace copper::panel
