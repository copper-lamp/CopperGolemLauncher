// Panel views: modules list, per-module configuration, settings and the HUD
// editor. Every view draws inside the content rect handed to it by the shell
// and only talks to the panel types in `ViewContext`.

#pragma once

#include <string>
#include <vector>

#include "PanelHudLayer.h"
#include "PanelPrefs.h"
#include "PanelRegistry.h"
#include "PanelTheme.h"
#include "PanelUi.h"

namespace copper::panel {

/** UI strings. Kept in one place so the wording stays consistent. */
namespace strings {
inline constexpr const char *kAppTitle = "铜傀儡";
inline constexpr const char *kPanelTitle = "模组面板";
inline constexpr const char *kTabModules = "模块";
inline constexpr const char *kTabHudEditor = "HUD 编辑";
inline constexpr const char *kTabSettings = "设置";
inline constexpr const char *kSearchPlaceholder = "搜索模块";
inline constexpr const char *kFilterAll = "全部";
inline constexpr const char *kFilterFavorites = "收藏";
inline constexpr const char *kFilterEnabled = "已启用";
inline constexpr const char *kFilterInbuilt = "内置";
inline constexpr const char *kFilterExternal = "外部";
inline constexpr const char *kEmptyNoMatches = "没有匹配的模块";
inline constexpr const char *kEmptyNoFavorites = "还没有收藏的模块";
inline constexpr const char *kEmptyNoMods = "当前没有已加载的模块";
inline constexpr const char *kEmptyNoEnabled = "没有已启用的模块";
inline constexpr const char *kGroupBuiltin = "内置模块";
inline constexpr const char *kConfigTitle = "模块配置";
inline constexpr const char *kBack = "返回";
inline constexpr const char *kClose = "关闭";
inline constexpr const char *kCancel = "取消";
inline constexpr const char *kSave = "保存";
inline constexpr const char *kReset = "重置";
inline constexpr const char *kResetAll = "全部居中";
inline constexpr const char *kConfirm = "确定";
inline constexpr const char *kToggleFailed = "模块拒绝了这次切换，已恢复原状态";
inline constexpr const char *kHudSaved = "HUD 布局已保存";
inline constexpr const char *kHudSaveFailed = "部分位置未保存，请重试";
inline constexpr const char *kHudReset = "HUD 元素已全部居中";
inline constexpr const char *kHudCanceled = "已放弃本次 HUD 调整";
inline constexpr const char *kKeybindCapture = "按下任意键";
inline constexpr const char *kKeybindNone = "未绑定";
inline constexpr const char *kKeybindSaved = "菜单键位已更新";
inline constexpr const char *kAppearanceReset = "外观已恢复默认";
inline constexpr const char *kLayoutReset = "面板位置与尺寸已恢复默认";
inline constexpr const char *kNotificationPreview = "通知预览";
inline constexpr const char *kNotificationPreviewBody = "这是一条示例通知";
inline constexpr const char *kLoadFailed = "加载失败";
inline constexpr const char *kHudEditorHint = "拖动按钮或元素，保存后生效";
inline constexpr const char *kHudNoElements = "没有可编辑的 HUD 元素";
inline constexpr const char *kHudNoElementsHint = "模组尚未上报可编辑的 HUD 元素";
inline constexpr const char *kHudButtonSize = "按钮尺寸";
inline constexpr const char *kHudUnsaved = "有未保存的调整";
inline constexpr const char *kNoConfig = "该模块没有可配置项";
inline constexpr const char *kAdvanced = "高级";
inline constexpr const char *kColorPicker = "颜色";
inline constexpr const char *kHex = "十六进制";
inline constexpr const char *kAlpha = "透明度";
inline constexpr const char *kHue = "色相";
inline constexpr const char *kSaturation = "饱和度";
inline constexpr const char *kValue = "明度";
} // namespace strings

struct ViewContext {
    Ui &ui;
    Registry &registry;
    PanelPrefs &prefs;
    Theme &theme;
    HudLayer &hud;
    PrefsStore *store = nullptr;
};

inline void PersistPrefs(ViewContext &context) {
    if (context.store != nullptr) {
        context.store->Store(context.prefs);
    }
}

/** Label + control split used by every settings style row. */
struct RowLayout {
    Rect row;
    Rect label;
    Rect control;
};

inline RowLayout LayoutRow(const Rect &row, const Metrics &metrics) {
    RowLayout layout;
    layout.row = row;
    const float controlWidth = Clamp(row.w * 0.42f, metrics.Dp(96.0f), metrics.Dp(168.0f));
    layout.control = Rect{row.Right() - controlWidth, row.y, controlWidth, row.h};
    layout.label = Rect{row.x, row.y, row.w - controlWidth - metrics.Dp(12.0f), row.h};
    return layout;
}

struct ModulesViewState {
    std::string search;
    int filter = 0;
    std::string configModuleId;
    std::string infoModuleId;
    bool infoOpen = false;
    /** Configuration page state. */
    std::string configCategory;
    std::string openColorKey;
    std::string captureKey;
    bool configShowAdvanced = false;
    std::vector<std::string> collapsedSections;
};

void DrawModulesView(ViewContext &context, ModulesViewState &state, const Rect &content);
void DrawConfigView(ViewContext &context, ModulesViewState &state, const Rect &content);

struct SettingsViewState {
    std::string openColorKey;
    std::string captureKey;
};

void DrawSettingsView(ViewContext &context, SettingsViewState &state, const Rect &content);

/**
 * HUD editor state. Positions are kept in HUD surface pixels, the same unit the
 * mod reports in `HudEditorElement`, so a drag maps one to one onto the game
 * frame. Nothing is written back until the user saves, which matches the
 * cancel semantics of the editor.
 */
struct HudEditorLayoutItem {
    std::string moduleId;
    std::string elementId;
    std::string displayName;
    std::string positionKeyX;
    std::string positionKeyY;
    std::string snapGroup;
    float x = 0.0f;
    float y = 0.0f;
    float width = 0.0f;
    float height = 0.0f;
    float gridSize = 0.0f;
    float snapThreshold = 12.0f;
    float gridGap = 4.0f;
    std::uint32_t snapFlags = 0;
    bool externalButton = false;
};

struct HudEditorViewState {
    std::vector<HudEditorLayoutItem> items;
    std::vector<HudEditorLayoutItem> saved;
    std::uint64_t signature = 0;
    bool initialized = false;
    bool dirty = false;
    std::string draggingKey;
    // Visual selection survives pointer release; draggingKey remains gesture ownership.
    std::string selectedKey;
    Vec2 dragStartPointer;
    Vec2 dragStartItem;
    bool guideVertical = false;
    bool guideHorizontal = false;
    float guideX = 0.0f;
    float guideY = 0.0f;
};

/**
 * Draws the full-window HUD editor. Returns true when the user asked to leave
 * the editor; the caller switches back to the shell.
 */
bool DrawHudEditorView(ViewContext &context, HudEditorViewState &state, const Rect &window);

/** Draws the module info dialog; returns true while it stays open. */
void DrawModuleInfoDialog(ViewContext &context, ModulesViewState &state);

/** Draws a colour picker inside [area]; returns true when the value changed. */
bool DrawColorPicker(ViewContext &context, const Rect &area, std::uint32_t *argb, std::uint64_t scope);

/** Maps an Android key code to a short label. */
std::string KeyCodeLabel(int keyCode);

} // namespace copper::panel
