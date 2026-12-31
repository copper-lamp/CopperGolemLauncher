// Panel shell implementation.

#include "PanelShell.h"

#include <algorithm>
#include <cmath>
#include <filesystem>
#include <system_error>

#include "PanelLog.h"

namespace copper::panel {

namespace {

constexpr float kShellFraction = 1.0f;
constexpr float kTitleBarHeightDp = 44.0f;
constexpr float kShellPaddingDp = 6.0f;
constexpr float kContentPaddingDp = 8.0f;

struct NavEntry {
    int section;
    Icon icon;
    const char *label;
};

const NavEntry kNavEntries[] = {
    {0, Icon::Boxes, strings::kTabModules},
    {1, Icon::PencilRuler, strings::kTabHudEditor},
    {2, Icon::Settings, strings::kTabSettings},
};

float DimOpacity(const PanelPrefs &prefs) {
    return Clamp(static_cast<float>(prefs.dim) / 100.0f, 0.0f, 1.0f);
}

Rect TitleBarRect(const Rect &shell, const Metrics &metrics) {
    return Rect{shell.x, shell.y, shell.w, metrics.Dp(kTitleBarHeightDp)};
}

} // namespace

PanelShell::PanelShell(Renderer &renderer, AlphaAtlas &atlas, ImageStore &images, InputRouter &input)
    : mInput(input), mTheme(), mUi(renderer, atlas, mTheme, mPrefs, mRegistry, input),
      mHud(mUi, mRegistry, images, mPrefs) {
    mUi.SetNotifier(&mHud.GetNotifications());
}

PanelShell::~PanelShell() { Shutdown(); }

void PanelShell::Initialize(const std::string &panelDirectory, const std::string &legacyPrefsPath,
                            const std::string &resetId, bool showFloatingEntry) {
    const std::string &root = panelDirectory;
    std::error_code error;
    std::filesystem::create_directories(root, error);
    if (error) {
        log::Warn("panel prefs directory unavailable: %s", error.message().c_str());
    }

    mStore.Start(root + "/preferences.json", legacyPrefsPath, resetId);
    mPrefs = mStore.Load();
    mPrefs.showFloatingEntry = showFloatingEntry;
    mPrefs.ClampValues();
    PublishedState initialInput;
    initialInput.menuKeybind = mPrefs.menuKeybind;
    mInput.Publish(initialInput);
    mTheme.Update(mPrefs, mSystemDark);
    mHud.GetFonts().SetCacheDirectory(root + "/fonts");

    log::Info("panel initialized (prefs=%s, accent=%d)", root.c_str(), mPrefs.accentSource);
}

void PanelShell::Shutdown() {
    mStore.FlushNow();
    mStore.Stop();
    mHud.GetNotifications().Clear();
}

void PanelShell::SetSystemDark(bool dark) { mSystemDark = dark; }

// ------------------------------------------------------------------ frame

void PanelShell::BeginFrame(const Metrics &metrics, float deltaSeconds, std::int64_t nowNanos, bool hudVisible) {
    mDelta = Clamp(deltaSeconds, 0.0f, 0.1f);
    mUiMetrics = metrics;
    mUiMetrics.textScale = static_cast<float>(mPrefs.textScale) / 100.0f;

    mTheme.Update(mPrefs, mSystemDark);
    mInput.BeginFrame(deltaSeconds);
    mUi.BeginFrame(mUiMetrics, deltaSeconds, nowNanos);

    mRegistry.Sync(mOpen || mEditorActive);
    mHud.GetNotifications().Update(deltaSeconds, mPrefs);

    const Vec2 floatingBefore = mPrefs.floatingPosition;
    bool positionChanged = false;
    const bool menuRequested = mHud.Update(mUiMetrics, mOpen || mEditorActive, mEditorActive, hudVisible, positionChanged);
    if (menuRequested) {
        mMenuRequest = true;
    }
    if (positionChanged || !(floatingBefore == mPrefs.floatingPosition)) {
        mStore.Store(mPrefs);
    }
}

void PanelShell::DrawHud(bool hudVisible) {
    const Metrics &metrics = mUi.GetMetrics();
    if (!mOpen && hudVisible) {
        mHud.DrawCommands(metrics, nullptr);
        mHud.DrawExternalButtons(metrics);
    }
    if (!mOpen && mHud.FloatingVisible(mEditorActive)) {
        mHud.DrawFloatingButton(metrics);
    }
}

void PanelShell::Draw() {
    const Metrics &metrics = mUi.GetMetrics();
    if (mEditorActive) {
        DrawEditor(metrics);
        return;
    }

    mVisibility.Step(mOpen ? 1.0f : 0.0f, mDelta);
    const float motion = Clamp(mVisibility.Value(), 0.0f, 1.05f);
    const float opacity = Saturate(motion);
    if (!mOpen && mVisibility.Settled() && opacity <= 0.001f) {
        mModulesState.configModuleId.clear();
        return;
    }

    if (mOpen && !mModulesState.infoOpen) {
        HandleShellDrag(ComputeShellRect(metrics), metrics);
    }
    const Rect shell = ComputeShellRect(metrics);
    const Pointer &pointer = mUi.PointerState();
    // Dismiss and hit-test in logical coordinates, not in the animated window.
    if (mOpen && !mModulesState.infoOpen && pointer.pressed && !shell.Contains(pointer.position)) {
        Close();
    }

    if (opacity <= 0.001f && !mOpen) {
        return;
    }
    const float dim = DimOpacity(mPrefs) * opacity;
    if (dim > 0.001f) {
        const Rect screen{0.0f, 0.0f, static_cast<float>(metrics.width), static_cast<float>(metrics.height)};
        // Split the batch so the game dim sits behind, not on top of, the panel.
        mUi.GetRenderer().PushClip(screen);
        mUi.FillRounded(screen, 0.0f, Color{0.0f, 0.0f, 0.0f, dim});
        mUi.GetRenderer().PopClip();
    }

    mUi.SetInteractive(mOpen && !mModulesState.infoOpen);
    {
        const Ui::PaintScope window(mUi, shell.Center(), 0.97f + 0.03f * motion,
                                    {0.0f, (1.0f - motion) * metrics.Dp(8.0f)}, opacity);
        DrawShell(shell);
    }
    mUi.SetInteractive(true);

    if (mOpen && !mEditorActive) {
        ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};
        DrawModuleInfoDialog(context, mModulesState);
    }
}

void PanelShell::DrawNotifications() {
    mHud.GetNotifications().Draw(mUi, mPrefs, mUi.GetMetrics());
}

void PanelShell::EndFrame() {
    mUi.EndFrame();

    PublishedState published;
    published.panelOpen = mOpen || mEditorActive;
    published.captureKey = mUi.KeyCapture();
    published.textFocus = mUi.HasTextFocus();
    published.menuKeybind = mPrefs.menuKeybind;

    const Metrics &metrics = mUi.GetMetrics();
    if (published.panelOpen) {
        published.regions.push_back(Rect{0.0f, 0.0f, static_cast<float>(metrics.width),
                                         static_cast<float>(metrics.height)});
    } else {
        if (mHud.FloatingVisible(false)) {
            const Rect entry = mHud.FloatingRect();
            if (!entry.Empty()) published.regions.push_back(entry);
        }
        mHud.AppendRegions(metrics, published.regions);
    }
    mInput.Publish(published);
}

// ------------------------------------------------------------------ state

void PanelShell::Open() {
    if (mOpen) {
        return;
    }
    mModulesState.configModuleId.clear();
    mOpen = true;
    mMenuRequest = false;
    mRegistry.Invalidate();
    log::Info("panel opened");
}

void PanelShell::Close() {
    if (!mOpen && !mEditorActive) {
        return;
    }
    mOpen = false;
    mEditorActive = false;
    mEditorState = HudEditorViewState{};
    mModulesState.infoOpen = false;
    // Retain the current configuration view for the visual tail; Open clears it before accepting input.
    mUi.ClearTextFocus();
    mUi.SetKeyCapture(false);
    mUi.CancelPointerCapture();
    mShellDragging = false;
    mShellResizing = false;
    if (mShellGeometryDirty) {
        NotifyLayoutChanged();
        mShellGeometryDirty = false;
    }
    mMenuRequest = false;
    log::Info("panel closed");
}

void PanelShell::Toggle() {
    if (mOpen) {
        Close();
    } else {
        Open();
    }
}

void PanelShell::HandleMenuRequest() {
    bool request = mMenuRequest;
    mMenuRequest = false;
    if (mInput.TakeMenuRequest()) {
        request = true;
    }
    if (!request) {
        return;
    }
    if (mEditorActive) {
        ExitEditor();
    } else {
        Toggle();
    }
}

bool PanelShell::HasVisibleContent() const {
    if (mOpen || mEditorActive || mVisibility.Value() > 0.001f || !mVisibility.Settled()) {
        return true;
    }
    return mHud.FloatingVisible(false) || mHud.GetNotifications().Active();
}

void PanelShell::EnterEditor() {
    mEditorActive = true;
    mEditorState = HudEditorViewState{};
    mModulesState.infoOpen = false;
    mModulesState.configModuleId.clear();
    mUi.ClearTextFocus();
    log::Info("hud editor entered");
}

void PanelShell::ExitEditor() {
    if (!mEditorActive) {
        return;
    }
    mEditorActive = false;
    mEditorState = HudEditorViewState{};
    mSection = Section::Modules;
    mPageReveal.Snap(0.55f);
    log::Info("hud editor left");
}

void PanelShell::NotifyLayoutChanged() { mStore.Store(mPrefs); }

// ------------------------------------------------------------------ geometry

float PanelShell::RemainingWidth(const Metrics &metrics, float shellWidth) const {
    const float available = static_cast<float>(metrics.width) - metrics.insetLeft - metrics.insetRight;
    return std::max(0.0f, available - shellWidth);
}

float PanelShell::RemainingHeight(const Metrics &metrics, float shellHeight) const {
    const float available = static_cast<float>(metrics.height) - metrics.insetTop - metrics.insetBottom;
    return std::max(0.0f, available - shellHeight);
}

Rect PanelShell::ComputeShellRect(const Metrics &metrics) const {
    const float availableW = static_cast<float>(metrics.width) - metrics.insetLeft - metrics.insetRight;
    const float availableH = static_cast<float>(metrics.height) - metrics.insetTop - metrics.insetBottom;
    const float baseW = availableW * kShellFraction;
    const float baseH = availableH * kShellFraction;
    const float minW = std::min(availableW, metrics.Dp(320.0f));
    const float minH = std::min(availableH, metrics.Dp(210.0f));

    const float width = Clamp(baseW * static_cast<float>(mPrefs.width) / 100.0f, minW, availableW);
    const float height = Clamp(baseH * static_cast<float>(mPrefs.height) / 100.0f, minH, availableH);
    const float remainingW = std::max(0.0f, availableW - width);
    const float remainingH = std::max(0.0f, availableH - height);

    const float x = metrics.insetLeft + remainingW * static_cast<float>(mPrefs.positionX) / 1000.0f;
    const float y = metrics.insetTop + remainingH * static_cast<float>(mPrefs.positionY) / 1000.0f;
    return Rect{x, y, width, height};
}

void PanelShell::HandleShellDrag(const Rect &shell, const Metrics &metrics) {
    const Pointer &pointer = mUi.PointerState();
    const Rect bar = TitleBarRect(shell, metrics);
    const Rect dragArea{bar.x, bar.y, metrics.Dp(30.0f), bar.h};

    const bool owns = mUi.Claim(dragArea, mUi.Id("shell.drag"));
    if (owns && !mShellDragging) {
        mShellDragging = true;
        mShellDragPointer = pointer.position;
        mShellDragOrigin = Vec2{shell.x, shell.y};
    }

    if (mShellDragging) {
        if (pointer.down) {
            const float availableW = static_cast<float>(metrics.width) - metrics.insetLeft - metrics.insetRight;
            const float availableH = static_cast<float>(metrics.height) - metrics.insetTop - metrics.insetBottom;
            const float maxX = metrics.insetLeft + std::max(0.0f, availableW - shell.w);
            const float maxY = metrics.insetTop + std::max(0.0f, availableH - shell.h);
            const float x = Clamp(mShellDragOrigin.x + (pointer.position.x - mShellDragPointer.x), metrics.insetLeft,
                                  std::max(metrics.insetLeft, maxX));
            const float y = Clamp(mShellDragOrigin.y + (pointer.position.y - mShellDragPointer.y), metrics.insetTop,
                                  std::max(metrics.insetTop, maxY));

            const float remainingW = RemainingWidth(metrics, shell.w);
            const float remainingH = RemainingHeight(metrics, shell.h);
            if (remainingW > 1.0f) {
                mPrefs.positionX = ClampInt(static_cast<int>(std::lround((x - metrics.insetLeft) / remainingW * 1000.0f)),
                                            0, 1000);
            }
            if (remainingH > 1.0f) {
                mPrefs.positionY = ClampInt(static_cast<int>(std::lround((y - metrics.insetTop) / remainingH * 1000.0f)),
                                            0, 1000);
            }
            mShellGeometryDirty = true;
        } else {
            mShellDragging = false;
            if (mShellGeometryDirty) {
                NotifyLayoutChanged();
                mShellGeometryDirty = false;
            }
        }
    }
}

void PanelShell::HandleShellResize(const Rect &shell, const Metrics &metrics) {
    const Pointer &pointer = mUi.PointerState();
    const float handle = metrics.Dp(26.0f);
    const Rect handleRect{shell.Right() - handle, shell.Bottom() - handle, handle, handle};
    const bool owns = mUi.Claim(handleRect, mUi.Id("shell.resize"));
    if (owns && !mShellResizing) {
        mShellResizing = true;
        mShellResizePointer = pointer.position;
        mShellResizeOrigin = Vec2{shell.x, shell.y};
        mShellResizeStartWidth = shell.w;
        mShellResizeStartHeight = shell.h;
    }
    if (mShellResizing) {
        if (pointer.down) {
            const float availableW = static_cast<float>(metrics.width) - metrics.insetLeft - metrics.insetRight;
            const float availableH = static_cast<float>(metrics.height) - metrics.insetTop - metrics.insetBottom;
            const float baseW = availableW * kShellFraction;
            const float baseH = availableH * kShellFraction;
            const float minW = std::min(availableW, metrics.Dp(320.0f));
            const float minH = std::min(availableH, metrics.Dp(210.0f));

            const float width = Clamp(mShellResizeStartWidth + (pointer.position.x - mShellResizePointer.x), minW,
                                      std::max(minW, baseW));
            const float height = Clamp(mShellResizeStartHeight + (pointer.position.y - mShellResizePointer.y), minH,
                                       std::max(minH, baseH));
            if (baseW > 1.0f) {
                mPrefs.width = ClampInt(static_cast<int>(std::lround(width / baseW * 100.0f)), 55, 100);
            }
            if (baseH > 1.0f) {
                mPrefs.height = ClampInt(static_cast<int>(std::lround(height / baseH * 100.0f)), 55, 100);
            }
            mShellGeometryDirty = true;
        } else {
            mShellResizing = false;
            if (mShellGeometryDirty) {
                NotifyLayoutChanged();
                mShellGeometryDirty = false;
            }
        }
    }
}

// ------------------------------------------------------------------ drawing

void PanelShell::DrawShell(const Rect &shell) {
    const Metrics &metrics = mUi.GetMetrics();
    const Tokens &shellTokens = mTheme.Shell();
    const Tokens &contentTokens = mTheme.Content();
    const float shellRadius = metrics.Dp(mTheme.Radius());
    const float contentRadius = std::min(metrics.Dp(12.0f), shellRadius);
    const float padding = metrics.Dp(kShellPaddingDp);

    Shadow windowShadow;
    windowShadow.color = Color{0.0f, 0.0f, 0.0f, 0.34f};
    windowShadow.blur = metrics.Dp(34.0f);
    windowShadow.offsetY = metrics.Dp(14.0f);
    mUi.FillShadowed(shell, shellRadius, Color{0.0f, 0.0f, 0.0f, 0.001f}, windowShadow);
    mUi.FillRounded(shell, shellRadius, shellTokens.background);

    const Rect titleBar = TitleBarRect(shell, metrics);

    // ---- title bar
    const float titlePad = metrics.Dp(12.0f);
    const float gripSize = metrics.Dp(16.0f);
    const Rect gripRect{titleBar.x + titlePad, titleBar.CenterY() - gripSize * 0.5f, gripSize, gripSize};
    mUi.DrawIcon(Icon::GripVertical, gripRect, shellTokens.onSurfaceDisabled);

    const float closeSize = metrics.Dp(30.0f);
    const Rect closeRect{titleBar.Right() - titlePad - closeSize, titleBar.CenterY() - closeSize * 0.5f, closeSize,
                         closeSize};
    mUi.PushScope("shell.chrome");
    if (mUi.IconButton(closeRect, mUi.Id("close"), Icon::X, shellTokens.onSurfaceVariant,
                       metrics.Dp(mTheme.ElementRadius()), shellTokens.surface)) {
        Close();
        mUi.SetInteractive(false);
    }

    const Rect navigation{gripRect.Right() + metrics.Dp(8.0f), titleBar.y,
                          std::max(0.0f, closeRect.x - gripRect.Right() - metrics.Dp(14.0f)), titleBar.h};
    DrawNavigation(navigation, metrics);
    mUi.PopScope();

    const Rect content{shell.x + padding, titleBar.Bottom(), shell.w - padding * 2.0f,
                       std::max(0.0f, shell.Bottom() - titleBar.Bottom() - metrics.Dp(27.0f))};

    if (content.w > 0.0f && content.h > 0.0f) {
        mUi.FillRounded(content, contentRadius, contentTokens.background);
        const float pad = metrics.Dp(kContentPaddingDp);
        const Rect view = content.Inset(std::min(pad, std::max(0.0f, std::min(content.w, content.h) * 0.5f - 1.0f)));
        ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};
        mPageReveal.Step(1.0f, mDelta);
        const Ui::PaintScope page(mUi, {}, 1.0f, {}, Saturate(mPageReveal.Value()));

        if (!mModulesState.configModuleId.empty()) {
            DrawConfigView(context, mModulesState, view);
        } else if (mSection == Section::Settings) {
            DrawSettingsView(context, mSettingsState, view);
        } else {
            DrawModulesView(context, mModulesState, view);
        }
    }

    if (mOpen && !mEditorActive) {
        HandleShellResize(shell, metrics);
    }

    // Resize affordance: two short strokes in the corner, drawn above content.
    const float gripInset = metrics.Dp(7.0f);
    const float lineLength = metrics.Dp(11.0f);
    const Color gripColor = shellTokens.onSurface.WithAlpha(0.28f);
    mUi.DrawLine(Vec2{shell.Right() - gripInset - lineLength, shell.Bottom() - gripInset},
                 Vec2{shell.Right() - gripInset, shell.Bottom() - gripInset - lineLength}, gripColor, metrics.Dp(1.4f));
    mUi.DrawLine(Vec2{shell.Right() - gripInset - lineLength * 0.5f, shell.Bottom() - gripInset},
                 Vec2{shell.Right() - gripInset, shell.Bottom() - gripInset - lineLength * 0.5f}, gripColor,
                 metrics.Dp(1.4f));
}

void PanelShell::DrawNavigation(const Rect &rect, const Metrics &metrics) {
    const Tokens &tokens = mTheme.Shell();
    const float height = metrics.Dp(34.0f);
    const float radius = metrics.Dp(mTheme.ElementRadius());
    const float top = rect.CenterY() - height * 0.5f;
    if (!mModulesState.configModuleId.empty()) {
        const Rect back{rect.x, top, std::min(rect.w, height), height};
        if (mUi.IconButton(back, mUi.Id("back"), Icon::ChevronLeft, tokens.onSurface, radius, tokens.surface)) {
            mModulesState.configModuleId.clear();
            mModulesState.openColorKey.clear();
            mModulesState.captureKey.clear();
            mUi.SetKeyCapture(false);
            mUi.ClearTextFocus();
            return;
        }
        const auto *module = mRegistry.FindModule(mModulesState.configModuleId);
        const Rect title{back.Right() + metrics.Dp(8.0f), rect.y,
                         std::max(0.0f, rect.Right() - back.Right() - metrics.Dp(8.0f)), rect.h};
        mUi.DrawTextInBox(module ? module->name : strings::kTabModules, title, 14.0f, tokens.onSurface, 600);
        return;
    }
    const float gap = metrics.Dp(4.0f);
    const float width = std::min(metrics.Dp(132.0f), std::max(0.0f, (rect.w - gap * 2.0f) / 3.0f));
    for (const NavEntry &entry : kNavEntries) {
        const Rect item{rect.x + static_cast<float>(entry.section) * (width + gap), top, width, height};
        const bool active = static_cast<int>(mSection) == entry.section;
        const Color ink = active ? tokens.accent : tokens.onSurfaceVariant;
        if (active) mUi.FillRounded(item, radius, tokens.accent.WithAlpha(0.16f));
        if (width < metrics.Dp(84.0f)) {
            if (!mUi.IconButton(item, mUi.Id(entry.label), entry.icon, ink, radius)) continue;
        } else {
            const float iconSize = metrics.Dp(17.0f);
            const Rect icon{item.x + metrics.Dp(10.0f), item.CenterY() - iconSize * 0.5f, iconSize, iconSize};
            mUi.DrawIcon(entry.icon, icon, ink);
            const Rect label{icon.Right() + metrics.Dp(6.0f), item.y, item.Right() - icon.Right() - metrics.Dp(12.0f), item.h};
            mUi.DrawTextInBox(entry.label, label, 12.0f, ink, 500);
            if (!mUi.Clicked(item, mUi.Id(entry.label))) continue;
        }
        mUi.ClearTextFocus();
        if (entry.section == 1) EnterEditor();
        else if (!active) {
            mSection = static_cast<Section>(entry.section);
            mPageReveal.Snap(0.62f);
        }
    }
}

void PanelShell::DrawEditor(const Metrics &metrics) {
    ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};
    const Rect window{0.0f, 0.0f, static_cast<float>(metrics.width), static_cast<float>(metrics.height)};
    if (DrawHudEditorView(context, mEditorState, window)) {
        ExitEditor();
    }
}

} // namespace copper::panel
