// Panel shell implementation.

#include "PanelShell.h"

#include <algorithm>
#include <cmath>
#include <filesystem>
#include <system_error>

#include "PanelLog.h"

namespace copper::panel {

namespace {

constexpr float kShellFraction = 0.90f;
constexpr float kTitleBarHeightDp = 44.0f;
constexpr float kNavWidthDp = 152.0f;
constexpr float kNavCompactWidthDp = 64.0f;
constexpr float kNavItemHeightDp = 48.0f;
constexpr float kShellPaddingDp = 10.0f;
constexpr float kContentPaddingDp = 16.0f;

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

void PanelShell::Initialize(const std::string &filesDirectory) {
    const std::string root = filesDirectory + "/copper_panel";
    std::error_code error;
    std::filesystem::create_directories(root, error);
    if (error) {
        log::Warn("panel prefs directory unavailable: %s", error.message().c_str());
    }

    mStore.Start(root + "/preferences.json");
    mPrefs = mStore.Load();
    mPrefs.ClampValues();
    mEnabledForSession = mPrefs.enabled;
    mTheme.Update(mPrefs, mSystemDark);
    mHud.GetFonts().SetCacheDirectory(root + "/fonts");

    log::Info("panel initialized (prefs=%s, accent=%d, theme=%d)", root.c_str(), mPrefs.accentSource,
              mPrefs.themeMode);
}

void PanelShell::Shutdown() {
    mStore.FlushNow();
    mStore.Stop();
    mHud.GetNotifications().Clear();
}

void PanelShell::SetSystemDark(bool dark) { mSystemDark = dark; }

// ------------------------------------------------------------------ frame

void PanelShell::BeginFrame(const Metrics &metrics, float deltaSeconds, std::int64_t nowNanos, bool hudVisible) {
    mUiMetrics = metrics;
    mUiMetrics.textScale = static_cast<float>(mPrefs.textScale) / 100.0f;

    mTheme.Update(mPrefs, mSystemDark);
    mInput.BeginFrame(deltaSeconds);
    mUi.BeginFrame(mUiMetrics, deltaSeconds, nowNanos);

    mRegistry.Sync(mOpen || mEditorActive);
    mHud.GetNotifications().Update(deltaSeconds, mPrefs);

    const Vec2 floatingBefore = mPrefs.floatingPosition;
    const bool menuRequested = mHud.Update(mUiMetrics, mOpen || mEditorActive, mEditorActive, hudVisible);
    if (menuRequested) {
        mMenuRequest = true;
    }
    if (!(floatingBefore == mPrefs.floatingPosition)) {
        mStore.Store(mPrefs);
    } else if (!mOpen && mInput.Primary().released) {
        mStore.Store(mPrefs);
    }
}

void PanelShell::DrawHud(bool hudVisible) {
    const Metrics &metrics = mUi.GetMetrics();
    if (!mOpen && hudVisible) {
        mHud.DrawCommands(metrics, nullptr);
        mHud.DrawExternalButtons(metrics);
    }
    if (!mOpen && mEnabledForSession) {
        mHud.DrawFloatingButton(metrics);
    }
}

void PanelShell::Draw() {
    const Metrics &metrics = mUi.GetMetrics();
    if (mEditorActive) {
        DrawEditor(metrics);
        return;
    }

    const float progress = mUi.Animate(mUi.Id("shell.visibility"), mOpen ? 1.0f : 0.0f, springs::kPanel);
    if (progress <= 0.001f && !mOpen) {
        mVisibilityAnimating = false;
        return;
    }
    mVisibilityAnimating = true;

    const Rect logical = ComputeShellRect(metrics);
    HandleShellDrag(logical, metrics);

    const Rect shell = ComputeShellRect(metrics);
    const Rect animated = ScaledAroundCenter(shell.Offset(0.0f, (1.0f - progress) * metrics.Dp(12.0f)),
                                             0.94f + 0.06f * progress);

    const float dim = DimOpacity(mPrefs) * progress;
    if (dim > 0.001f) {
        mUi.FillRounded(Rect{0.0f, 0.0f, static_cast<float>(metrics.width), static_cast<float>(metrics.height)}, 0.0f,
                        Color{0.0f, 0.0f, 0.0f, dim});
    }

    // Tapping the dim closes the panel. The whole window is already published
    // as an interactive region, so the game never sees this touch.
    const Pointer &pointer = mUi.PointerState();
    if (pointer.pressed && !animated.Contains(pointer.position)) {
        Close();
        return;
    }

    DrawShell(animated, progress);

    ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};
    DrawModuleInfoDialog(context, mModulesState);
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
        if (mEnabledForSession && mHud.FloatingVisible(false)) {
            published.regions.push_back(mHud.FloatingRect(metrics));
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
    if (!mEnabledForSession) {
        log::Warn("panel open ignored: disabled for this launch");
        return;
    }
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
    mModulesState.configModuleId.clear();
    mUi.ClearTextFocus();
    mUi.SetKeyCapture(false);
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
    if (mOpen || mEditorActive || mVisibilityAnimating) {
        return true;
    }
    return (mEnabledForSession && mHud.FloatingVisible(false)) || mHud.GetNotifications().Active();
}

bool PanelShell::NeedsBackdrop() const {
    // The floating button is drawn with plain fills and a shadow; only the
    // panel, the HUD editor and notifications paint glass.
    return mOpen || mEditorActive || mVisibilityAnimating || mHud.GetNotifications().Active();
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
    const Rect dragArea{bar.x, bar.y, std::max(0.0f, bar.w - metrics.Dp(64.0f)), bar.h};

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

void PanelShell::DrawShell(const Rect &shell, float progress) {
    const Metrics &metrics = mUi.GetMetrics();
    const Tokens &shellTokens = mTheme.Shell();
    const Tokens &contentTokens = mTheme.Content();
    const float shellRadius = metrics.Dp(mTheme.Radius());
    const float contentRadius = std::min(metrics.Dp(12.0f), shellRadius);
    const float padding = metrics.Dp(kShellPaddingDp);

    Shadow windowShadow;
    windowShadow.color = Color{0.0f, 0.0f, 0.0f, 0.34f * progress};
    windowShadow.blur = metrics.Dp(34.0f);
    windowShadow.offsetY = metrics.Dp(14.0f);
    mUi.FillShadowed(shell, shellRadius, Color{0.0f, 0.0f, 0.0f, 0.001f}, windowShadow);
    mUi.DrawGlass(shell, shellTokens.glass, 1.0f);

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
        mUi.PopScope();
        return;
    }

    const Rect titleBox{gripRect.Right() + metrics.Dp(8.0f), titleBar.y,
                        std::max(metrics.Dp(40.0f), closeRect.x - gripRect.Right() - metrics.Dp(20.0f)), titleBar.h};
    mUi.DrawTextInBox(strings::kPanelTitle, titleBox, 13.5f, shellTokens.onSurface, 600);
    const std::string countLabel = std::to_string(mRegistry.Modules().size()) + " 个模块";
    const float measure = mUi.MeasureText(strings::kPanelTitle, 13.5f, 600);
    if (titleBox.w > measure + metrics.Dp(70.0f)) {
        const Rect countBox{titleBox.x + measure + metrics.Dp(10.0f), titleBar.y,
                            titleBox.w - measure - metrics.Dp(10.0f), titleBar.h};
        mUi.DrawTextInBox(countLabel, countBox, 10.5f, shellTokens.onSurfaceVariant, 400);
    }
    mUi.PopScope();

    // ---- body split
    const Rect body{shell.x + padding, titleBar.Bottom(), shell.w - padding * 2.0f,
                    shell.h - (titleBar.Bottom() - shell.y) - padding};
    if (body.w <= 0.0f || body.h <= 0.0f) {
        return;
    }

    const float navWidth = body.w < metrics.Dp(560.0f) ? metrics.Dp(kNavCompactWidthDp) : metrics.Dp(kNavWidthDp);
    const float gap = metrics.Dp(10.0f);
    const Rect nav{body.x, body.y, navWidth, body.h};
    const Rect content{nav.Right() + gap, body.y, std::max(0.0f, body.Right() - nav.Right() - gap), body.h};

    DrawSidebar(nav, metrics);

    if (content.w > 0.0f && content.h > 0.0f) {
        mUi.DrawGlass(content, contentTokens.glass, 1.0f);
        const float pad = metrics.Dp(kContentPaddingDp);
        const Rect view = content.Inset(std::min(pad, content.w * 0.5f - 1.0f));
        ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};

        if (!mModulesState.configModuleId.empty()) {
            DrawConfigView(context, mModulesState, view);
        } else if (mSection == Section::Settings) {
            DrawSettingsView(context, mSettingsState, view);
        } else {
            DrawModulesView(context, mModulesState, view);
        }
    }

    HandleShellResize(shell, metrics);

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

void PanelShell::DrawSidebar(const Rect &rect, const Metrics &metrics) {
    const Tokens &tokens = mTheme.Shell();
    const bool compact = rect.w < metrics.Dp(100.0f);
    const float itemHeight = metrics.Dp(kNavItemHeightDp);
    const float gap = metrics.Dp(4.0f);
    const float itemInset = metrics.Dp(6.0f);
    const float itemWidth = rect.w - itemInset * 2.0f;
    const float itemRadius = metrics.Dp(mTheme.ElementRadius() + 2.0f);

    mUi.PushScope("shell.nav");
    float y = rect.y + metrics.Dp(4.0f);
    for (const NavEntry &entry : kNavEntries) {
        const bool active = entry.section == 1 ? mEditorActive : (mSection == static_cast<Section>(entry.section) &&
                                                                  !mEditorActive && mModulesState.configModuleId.empty());
        const Rect itemRect{rect.x + itemInset, y, itemWidth, itemHeight};
        const std::uint64_t id = mUi.Id(entry.label);

        const float press = mUi.PressAmount(id, itemRect);
        const float selection = mUi.Animate(id ^ 0x5DEECE66Dull, active ? 1.0f : 0.0f, springs::kSection);
        const Rect draw = ScaledAroundCenter(itemRect, 1.0f - 0.02f * press);

        if (selection > 0.01f) {
            mUi.FillRounded(draw, itemRadius, tokens.accent.WithAlpha(0.16f * selection));
        }
        if (press > 0.01f) {
            mUi.FillRounded(draw, itemRadius, Color{0.0f, 0.0f, 0.0f, 0.06f * press});
        }

        const Color ink = Color::Mix(tokens.onSurfaceVariant, tokens.accent, selection);
        if (compact) {
            const float iconSize = metrics.Dp(20.0f);
            mUi.DrawIcon(entry.icon, Rect{draw.CenterX() - iconSize * 0.5f, draw.CenterY() - iconSize * 0.5f, iconSize,
                                          iconSize},
                         ink);
        } else {
            const float iconSize = metrics.Dp(19.0f);
            const Rect iconRect{draw.x + metrics.Dp(12.0f), draw.CenterY() - iconSize * 0.5f, iconSize, iconSize};
            mUi.DrawIcon(entry.icon, iconRect, ink);
            const Rect labelRect{iconRect.Right() + metrics.Dp(10.0f), draw.y, draw.Right() - iconRect.Right() -
                                                                                 metrics.Dp(18.0f), draw.h};
            mUi.DrawTextInBox(entry.label, labelRect, 12.0f, ink, 500);
        }

        if (mUi.Clicked(itemRect, id)) {
            if (entry.section == 1) {
                EnterEditor();
            } else {
                mSection = static_cast<Section>(entry.section);
                if (mSection == Section::Modules) {
                    mModulesState.configModuleId.clear();
                }
            }
        }

        y += itemHeight + gap;
    }
    mUi.PopScope();
}

void PanelShell::DrawEditor(const Metrics &metrics) {
    ViewContext context{mUi, mRegistry, mPrefs, mTheme, mHud, &mStore};
    const Rect window{0.0f, 0.0f, static_cast<float>(metrics.width), static_cast<float>(metrics.height)};
    if (DrawHudEditorView(context, mEditorState, window)) {
        ExitEditor();
    }
}

} // namespace copper::panel
