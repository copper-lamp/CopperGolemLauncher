// Settings view: appearance, layout, floating button, notifications and controls.

#include "PanelViews.h"

#include <algorithm>
#include <cmath>

namespace copper::panel {

namespace {

enum class SettingKind {
    Segmented,
    Slider,
    Toggle,
    PaletteGrid,
    AccentGrid,
    CustomAccent,
    PositionGrid,
    Button,
    Keybind,
};

enum class SettingKey {
    GlassBlur,
    GlassBrightness,
    GlassOpacity,
    Palette,
    AccentSource,
    CustomAccent,
    TextScale,
    Radius,
    ElementRadius,
    PanelOpacity,
    CompactMode,
    Width,
    Height,
    Dim,
    ResetLayout,
    ButtonSize,
    ButtonShape,
    FloatingOpacity,
    PauseMenuOnly,
    NotificationEnabled,
    NotificationPosition,
    NotificationDuration,
    NotificationLimit,
    NotificationCompact,
    NotificationProgress,
    NotificationPreview,
    PanelEnabled,
    MenuKeybind,
    ResetAppearance,
};

struct SettingRow {
    SettingKind kind = SettingKind::Toggle;
    SettingKey key = SettingKey::PanelEnabled;
    const char *label = "";
    std::vector<std::string> options;
    int selected = 0;
    float value = 0.0f;
    float min = 0.0f;
    float max = 0.0f;
    float step = 0.0f;
    bool boolValue = false;
    bool integer = true;
    float height = 48.0f;
};

void ApplyInt(ViewContext &context, SettingKey key, int value) {
    PanelPrefs &prefs = context.prefs;
    switch (key) {
    case SettingKey::GlassBlur:
    case SettingKey::GlassBrightness:
    case SettingKey::GlassOpacity:
        if (key == SettingKey::GlassBlur) prefs.glassBlur = ClampInt(value, 0, 100);
        if (key == SettingKey::GlassBrightness) prefs.glassBrightness = ClampInt(value, 0, 100);
        if (key == SettingKey::GlassOpacity) prefs.glassOpacity = ClampInt(value, 0, 100);
        break;
    case SettingKey::Palette:
        prefs.palette = ClampInt(value, 0, Theme::PaletteCount() - 1);
        break;
    case SettingKey::AccentSource:
        prefs.accentSource = ClampInt(value, 0, 1);
        break;
    case SettingKey::ButtonShape:
        prefs.buttonShape = ClampInt(value, 0, 2);
        break;
    case SettingKey::NotificationPosition:
        prefs.notificationPosition = ClampInt(value, 0, 5);
        break;
    default:
        break;
    }
    PersistPrefs(context);
}

void ApplyFloat(ViewContext &context, SettingKey key, float value) {
    PanelPrefs &prefs = context.prefs;
    switch (key) {
    // 三个玻璃外观项走滑块，写入必须在这里；否则拖动值被丢弃，界面重建回旧值（回弹）。
    case SettingKey::GlassBlur:
        prefs.glassBlur = ClampInt(static_cast<int>(std::lround(value)), 0, 100);
        break;
    case SettingKey::GlassBrightness:
        prefs.glassBrightness = ClampInt(static_cast<int>(std::lround(value)), 0, 100);
        break;
    case SettingKey::GlassOpacity:
        prefs.glassOpacity = ClampInt(static_cast<int>(std::lround(value)), 0, 100);
        break;
    case SettingKey::TextScale:
        prefs.textScale = ClampInt(static_cast<int>(std::lround(value)), 85, 135);
        break;
    case SettingKey::Radius:
        prefs.radius = ClampInt(static_cast<int>(std::lround(value)), 6, 22);
        break;
    case SettingKey::ElementRadius:
        prefs.elementRadius = ClampInt(static_cast<int>(std::lround(value)), 3, 14);
        break;
    case SettingKey::PanelOpacity:
        prefs.panelOpacity = ClampInt(static_cast<int>(std::lround(value)), 70, 100);
        break;
    case SettingKey::Width:
        prefs.width = ClampInt(static_cast<int>(std::lround(value)), 55, 100);
        break;
    case SettingKey::Height:
        prefs.height = ClampInt(static_cast<int>(std::lround(value)), 55, 100);
        break;
    case SettingKey::Dim:
        prefs.dim = ClampInt(static_cast<int>(std::lround(value)), 0, 60);
        break;
    case SettingKey::ButtonSize:
        prefs.buttonSize = ClampInt(static_cast<int>(std::lround(value)), 32, 76);
        break;
    case SettingKey::FloatingOpacity:
        prefs.floatingOpacity = ClampInt(static_cast<int>(std::lround(value)), 0, 100);
        break;
    case SettingKey::NotificationDuration:
        prefs.notificationDuration = ClampInt(static_cast<int>(std::lround(value)), 1000, 6000);
        break;
    case SettingKey::NotificationLimit:
        prefs.notificationLimit = ClampInt(static_cast<int>(std::lround(value)), 1, 4);
        break;
    default:
        break;
    }
    PersistPrefs(context);
}

void ApplyBool(ViewContext &context, SettingKey key, bool value) {
    PanelPrefs &prefs = context.prefs;
    switch (key) {
    case SettingKey::CompactMode:
        prefs.compactMode = value;
        break;
    case SettingKey::PauseMenuOnly:
        prefs.pauseMenuOnly = value;
        break;
    case SettingKey::NotificationEnabled:
        prefs.notificationDisabled = !value;
        break;
    case SettingKey::NotificationCompact:
        prefs.notificationCompact = value;
        break;
    case SettingKey::NotificationProgress:
        prefs.notificationProgress = value;
        break;
    case SettingKey::PanelEnabled:
        prefs.enabled = value;
        break;
    default:
        break;
    }
    PersistPrefs(context);
}

SettingRow MakeSegmented(SettingKey key, const char *label, std::vector<std::string> options, int selected) {
    SettingRow row;
    row.kind = SettingKind::Segmented;
    row.key = key;
    row.label = label;
    row.options = std::move(options);
    row.selected = selected;
    return row;
}

SettingRow MakeSlider(SettingKey key, const char *label, float value, float min, float max, float step, bool integer) {
    SettingRow row;
    row.kind = SettingKind::Slider;
    row.key = key;
    row.label = label;
    row.value = value;
    row.min = min;
    row.max = max;
    row.step = step;
    row.integer = integer;
    return row;
}

SettingRow MakeToggle(SettingKey key, const char *label, bool value) {
    SettingRow row;
    row.kind = SettingKind::Toggle;
    row.key = key;
    row.label = label;
    row.boolValue = value;
    return row;
}

SettingRow MakeGrid(SettingKind kind, SettingKey key, const char *label) {
    SettingRow row;
    row.kind = kind;
    row.key = key;
    row.label = label;
    return row;
}

SettingRow MakeButton(SettingKey key, const char *label) {
    SettingRow row;
    row.kind = SettingKind::Button;
    row.key = key;
    row.label = label;
    return row;
}

} // namespace

void DrawSettingsView(ViewContext &context, SettingsViewState &state, const Rect &content) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    PanelPrefs &prefs = context.prefs;
    const float pad = metrics.Dp(12.0f);
    const Rect inner = content.Inset(pad);
    const float gap = metrics.Dp(8.0f);

    ui.PushScope("settings");

    // ---- sub page chips
    const std::vector<std::string> pages = {"外观", "布局", "悬浮按钮", "通知", "控制"};
    const float chipHeight = metrics.Dp(28.0f);
    float totalWidth = 0.0f;
    std::vector<float> widths;
    for (const std::string &page : pages) {
        const float width = ui.MeasureText(page, 12.0f, 500) + metrics.Dp(24.0f);
        widths.push_back(width);
        totalWidth += width;
    }
    totalWidth += gap * static_cast<float>(pages.size() - 1);
    const float scale = totalWidth > inner.w ? inner.w / totalWidth : 1.0f;
    float chipX = inner.x;
    for (std::size_t index = 0; index < pages.size(); ++index) {
        const Rect chipRect{chipX, inner.y, widths[index] * scale, chipHeight};
        if (ui.Chip(chipRect, ui.Id("page") + index, pages[index], prefs.settingsPage == static_cast<int>(index),
                    tokens)) {
            prefs.settingsPage = static_cast<int>(index);
            PersistPrefs(context);
        }
        chipX += chipRect.w + gap;
    }

    const Rect body{inner.x, inner.y + chipHeight + gap, inner.w, inner.Bottom() - inner.y - chipHeight - gap};

    // ---- build the rows for the active sub page
    std::vector<SettingRow> rows;
    switch (prefs.settingsPage) {
    case 0:
        // 玻璃外观：只有这三个可调项，不再有明暗模式。
        rows.push_back(MakeSlider(SettingKey::GlassBlur, "背景模糊", static_cast<float>(prefs.glassBlur), 0.0f, 100.0f, 5.0f, true));
        rows.push_back(MakeSlider(SettingKey::GlassBrightness, "背景亮度", static_cast<float>(prefs.glassBrightness), 0.0f, 100.0f, 5.0f, true));
        rows.push_back(MakeSlider(SettingKey::GlassOpacity, "不透明度", static_cast<float>(prefs.glassOpacity), 0.0f, 100.0f, 5.0f, true));
        rows.push_back(MakeGrid(SettingKind::PaletteGrid, SettingKey::Palette, "调色板"));
        rows.push_back(MakeSegmented(SettingKey::AccentSource, "强调色来源", {"调色板", "自定义"}, prefs.accentSource));
        rows.push_back(MakeGrid(SettingKind::AccentGrid, SettingKey::CustomAccent, "强调色"));
        rows.push_back(MakeSlider(SettingKey::TextScale, "文字大小", static_cast<float>(prefs.textScale), 85.0f, 135.0f,
                                  1.0f, true));
        rows.push_back(MakeSlider(SettingKey::Radius, "面板圆角", static_cast<float>(prefs.radius), 6.0f, 22.0f, 1.0f, true));
        rows.push_back(MakeSlider(SettingKey::ElementRadius, "元素圆角", static_cast<float>(prefs.elementRadius), 3.0f,
                                  14.0f, 1.0f, true));
        rows.push_back(MakeSlider(SettingKey::PanelOpacity, "面板不透明度", static_cast<float>(prefs.panelOpacity), 70.0f,
                                  100.0f, 1.0f, true));
        break;
    case 1:
        rows.push_back(MakeToggle(SettingKey::CompactMode, "紧凑模式", prefs.compactMode));
        rows.push_back(MakeSlider(SettingKey::Width, "面板宽度", static_cast<float>(prefs.width), 55.0f, 100.0f, 1.0f, true));
        rows.push_back(MakeSlider(SettingKey::Height, "面板高度", static_cast<float>(prefs.height), 55.0f, 100.0f, 1.0f,
                                  true));
        rows.push_back(MakeSlider(SettingKey::Dim, "背景遮罩", static_cast<float>(prefs.dim), 0.0f, 60.0f, 1.0f, true));
        rows.push_back(MakeButton(SettingKey::ResetLayout, "重置位置与尺寸"));
        break;
    case 2:
        rows.push_back(MakeSlider(SettingKey::ButtonSize, "按钮大小", static_cast<float>(prefs.buttonSize), 32.0f, 76.0f,
                                  1.0f, true));
        rows.push_back(MakeSegmented(SettingKey::ButtonShape, "按钮形状", {"圆角", "圆形", "极简"}, prefs.buttonShape));
        rows.push_back(MakeSlider(SettingKey::FloatingOpacity, "按钮不透明度", static_cast<float>(prefs.floatingOpacity),
                                  0.0f, 100.0f, 1.0f, true));
        rows.push_back(MakeToggle(SettingKey::PauseMenuOnly, "仅暂停菜单显示", prefs.pauseMenuOnly));
        break;
    case 3:
        rows.push_back(MakeToggle(SettingKey::NotificationEnabled, "启用通知", !prefs.notificationDisabled));
        rows.push_back(MakeGrid(SettingKind::PositionGrid, SettingKey::NotificationPosition, "通知位置"));
        rows.push_back(MakeSlider(SettingKey::NotificationDuration, "通知时长",
                                  static_cast<float>(prefs.notificationDuration), 1000.0f, 6000.0f, 100.0f, true));
        rows.push_back(MakeSlider(SettingKey::NotificationLimit, "同时显示条数", static_cast<float>(prefs.notificationLimit),
                                  1.0f, 4.0f, 1.0f, true));
        rows.push_back(MakeToggle(SettingKey::NotificationCompact, "紧凑通知", prefs.notificationCompact));
        rows.push_back(MakeToggle(SettingKey::NotificationProgress, "显示进度条", prefs.notificationProgress));
        rows.push_back(MakeButton(SettingKey::NotificationPreview, "预览通知"));
        break;
    default:
        rows.push_back(MakeToggle(SettingKey::PanelEnabled, "启用面板（下次启动生效）", prefs.enabled));
        rows.push_back(MakeButton(SettingKey::MenuKeybind, "菜单键位"));
        rows.push_back(MakeButton(SettingKey::ResetAppearance, "恢复默认外观"));
        break;
    }

    float contentHeight = 0.0f;
    for (SettingRow &row : rows) {
        switch (row.kind) {
        case SettingKind::PaletteGrid:
        case SettingKind::AccentGrid:
        case SettingKind::PositionGrid:
            row.height = metrics.Dp(72.0f);
            break;
        case SettingKind::CustomAccent:
            row.height = metrics.Dp(72.0f);
            break;
        default:
            row.height = metrics.Dp(48.0f);
            break;
        }
        contentHeight += row.height + metrics.Dp(2.0f);
    }
    if (!state.openColorKey.empty()) {
        contentHeight += metrics.Dp(184.0f);
    }

    float offset = 0.0f;
    ui.ScrollArea(body, ui.Id("scroll"), contentHeight, &offset);
    ui.GetRenderer().PushClip(body);

    float y = body.y - offset;
    for (SettingRow &row : rows) {
        const Rect rect{body.x, y, body.w, row.height};
        const std::uint64_t id = ui.Id(row.label);
        const RowLayout layout = LayoutRow(rect, metrics);

        if (rect.Bottom() >= body.y - metrics.Dp(220.0f) && rect.y <= body.Bottom() + metrics.Dp(220.0f)) {
            switch (row.kind) {
            case SettingKind::Segmented: {
                ui.DrawTextInBox(row.label, layout.label, 12.5f, tokens.onSurface, 500);
                int next = row.selected;
                if (ui.Segmented(layout.control, id, row.options, row.selected, &next, tokens)) {
                    ApplyInt(context, row.key, next);
                }
                break;
            }
            case SettingKind::Slider: {
                ui.DrawTextInBox(row.label, layout.label, 12.5f, tokens.onSurface, 500);
                float next = row.value;
                const Rect sliderRect{layout.control.x, layout.control.CenterY() - metrics.Dp(18.0f),
                                      layout.control.w - metrics.Dp(52.0f), metrics.Dp(36.0f)};
                if (ui.Slider(sliderRect, id, row.value, row.min, row.max, row.step, &next, tokens)) {
                    ApplyFloat(context, row.key, next);
                }
                std::string valueText = row.integer ? std::to_string(static_cast<int>(std::lround(next)))
                                                    : FormatFloat(next);
                if (row.key == SettingKey::NotificationDuration) {
                    valueText = std::to_string(static_cast<int>(std::lround(next)) / 100) + "s";
                }
                ui.DrawTextInBox(valueText, Rect{sliderRect.Right(), layout.control.y, metrics.Dp(50.0f), layout.control.h},
                                 11.5f, tokens.onSurfaceVariant, 500, TextAlign::Right);
                break;
            }
            case SettingKind::Toggle: {
                ui.DrawTextInBox(row.label, layout.label, 12.5f, tokens.onSurface, 500);
                bool value = row.boolValue;
                const Rect toggleRect{layout.control.Right() - metrics.Dp(42.0f), layout.control.CenterY() - metrics.Dp(12.0f),
                                      metrics.Dp(42.0f), metrics.Dp(24.0f)};
                if (ui.Toggle(toggleRect, id, &value, tokens)) {
                    ApplyBool(context, row.key, value);
                }
                break;
            }
            case SettingKind::PaletteGrid: {
                ui.DrawTextInBox(row.label, Rect{rect.x, rect.y, rect.w, metrics.Dp(22.0f)}, 12.5f, tokens.onSurface, 500);
                const int count = Theme::PaletteCount();
                const float swatchSize = metrics.Dp(26.0f);
                const float swatchGap = metrics.Dp(8.0f);
                for (int index = 0; index < count; ++index) {
                    const Rect swatch{rect.x + (swatchSize + swatchGap) * static_cast<float>(index),
                                      rect.y + metrics.Dp(26.0f), swatchSize, swatchSize};
                    if (ui.Swatch(swatch, id + static_cast<std::uint64_t>(index) + 1, Theme::PaletteAt(index).accent,
                                  prefs.palette == index, tokens)) {
                        ApplyInt(context, SettingKey::Palette, index);
                    }
                }
                const PaletteInfo &palette = Theme::PaletteAt(prefs.palette);
                ui.DrawTextInBox(palette.name, Rect{rect.Right() - metrics.Dp(90.0f), rect.y + metrics.Dp(26.0f),
                                                    metrics.Dp(90.0f), metrics.Dp(26.0f)},
                                 11.5f, tokens.onSurfaceVariant, 500, TextAlign::Right);
                break;
            }
            case SettingKind::AccentGrid: {
                ui.DrawTextInBox(row.label, Rect{rect.x, rect.y, rect.w, metrics.Dp(22.0f)}, 12.5f, tokens.onSurface, 500);
                static constexpr std::uint32_t kSwatches[] = {0xFF737380u, 0xFF487CE8u, 0xFF9254ECu,
                                                              0xFFF05F88u, 0xFFD3A64Cu, 0xFF18B1CFu};
                const float swatchSize = metrics.Dp(26.0f);
                const float swatchGap = metrics.Dp(8.0f);
                for (int index = 0; index < 6; ++index) {
                    const Rect swatch{rect.x + (swatchSize + swatchGap) * static_cast<float>(index), rect.y + metrics.Dp(26.0f),
                                      swatchSize, swatchSize};
                    if (ui.Swatch(swatch, id + static_cast<std::uint64_t>(index) + 1, kSwatches[index],
                                  prefs.accentSource == 1 && prefs.customAccent == kSwatches[index], tokens)) {
                        prefs.customAccent = kSwatches[index];
                        prefs.accentSource = 1;
                        PersistPrefs(context);
                    }
                }
                const Rect customRect{rect.x + (swatchSize + swatchGap) * 7.0f, rect.y + metrics.Dp(26.0f), swatchSize,
                                      swatchSize};
                if (ui.Swatch(customRect, id + 50u, prefs.customAccent, state.openColorKey == "accent", tokens)) {
                    state.openColorKey = state.openColorKey == "accent" ? std::string() : "accent";
                }
                ui.DrawTextInBox("自定义", Rect{customRect.Right() + metrics.Dp(8.0f), customRect.y, metrics.Dp(60.0f),
                                                customRect.h},
                                 11.5f, tokens.onSurfaceVariant, 500);
                if (state.openColorKey == "accent") {
                    std::uint32_t edited = prefs.customAccent;
                    const Rect picker{rect.x, rect.Bottom() + metrics.Dp(4.0f), rect.w, metrics.Dp(180.0f)};
                    if (DrawColorPicker(context, picker, &edited, id + 100u)) {
                        prefs.customAccent = edited;
                        prefs.accentSource = 1;
                        PersistPrefs(context);
                    }
                }
                break;
            }
            case SettingKind::CustomAccent:
                break;
            case SettingKind::PositionGrid: {
                ui.DrawTextInBox(row.label, Rect{rect.x, rect.y, rect.w, metrics.Dp(22.0f)}, 12.5f, tokens.onSurface, 500);
                static const char *kPositions[] = {"左上", "中上", "右上", "左下", "中下", "右下"};
                const float chipWidth = (rect.w - metrics.Dp(8.0f) * 2.0f) / 3.0f;
                const float chipHeight = metrics.Dp(24.0f);
                for (int index = 0; index < 6; ++index) {
                    const Rect chip{rect.x + (chipWidth + metrics.Dp(8.0f)) * static_cast<float>(index % 3),
                                    rect.y + metrics.Dp(24.0f) + (chipHeight + metrics.Dp(4.0f)) * static_cast<float>(index / 3),
                                    chipWidth, chipHeight};
                    if (ui.Chip(chip, id + static_cast<std::uint64_t>(index) + 1, kPositions[index],
                                prefs.notificationPosition == index, tokens, 11.0f)) {
                        ApplyInt(context, SettingKey::NotificationPosition, index);
                    }
                }
                break;
            }
            case SettingKind::Button: {
                if (row.key == SettingKey::MenuKeybind) {
                    const bool capturing = state.captureKey == "menu";
                    ui.DrawTextInBox(row.label, layout.label, 12.5f, tokens.onSurface, 500);
                    if (ui.KeybindButton(layout.control, id, capturing ? strings::kKeybindCapture
                                                                      : KeyCodeLabel(prefs.menuKeybind),
                                         capturing, tokens)) {
                        state.captureKey = capturing ? std::string() : "menu";
                        ui.SetKeyCapture(!capturing);
                    }
                    if (capturing) {
                        for (const KeyEvent &key : ui.Keys()) {
                            if (!key.down) {
                                continue;
                            }
                            prefs.menuKeybind = key.keyCode == 4 ? 0 : key.keyCode;
                            PersistPrefs(context);
                            state.captureKey.clear();
                            ui.SetKeyCapture(false);
                            ui.Notify("settings.keybind", "键位", strings::kKeybindSaved, Icon::Keyboard);
                            break;
                        }
                    }
                } else {
                    const Rect buttonRect{layout.control.x, layout.control.y + metrics.Dp(6.0f), layout.control.w,
                                          layout.control.h - metrics.Dp(12.0f)};
                    ui.DrawTextInBox(row.label, layout.label, 12.5f, tokens.onSurface, 500);
                    if (ui.Button(buttonRect, id, row.label, Icon::Count, tokens.surface, tokens.onSurface,
                                  metrics.Dp(context.theme.ElementRadius()), 12.0f)) {
                        switch (row.key) {
                        case SettingKey::ResetLayout:
                            prefs.ResetLayout();
                            PersistPrefs(context);
                            ui.Notify("settings.layout", "布局", strings::kLayoutReset, Icon::LayoutGrid);
                            break;
                        case SettingKey::ResetAppearance:
                            prefs.ResetAppearance();
                            PersistPrefs(context);
                            ui.Notify("settings.appearance", "外观", strings::kAppearanceReset, Icon::Palette);
                            break;
                        case SettingKey::NotificationPreview:
                            ui.Notify("settings.preview", strings::kNotificationPreview,
                                      strings::kNotificationPreviewBody, Icon::Bell);
                            break;
                        default:
                            break;
                        }
                    }
                }
                break;
            }
            case SettingKind::Keybind:
                break;
            }
        }
        y += row.height + metrics.Dp(2.0f);
    }

    ui.GetRenderer().PopClip();
    ui.DrawScrollbar(body, offset, contentHeight, tokens);
    ui.PopScope();
}

} // namespace copper::panel
