// HUD editor overlay.
//
// The editor takes over the whole window: the game keeps rendering underneath,
// a dim layer separates the two, and every element a mod reported through
// `submitHudEditorElements` becomes a draggable box. Drags are snapped against
// the grid / sibling elements / the screen centre before they are stored in the
// panel-side layout; nothing reaches the mod until the user saves.

#include "PanelViews.h"
#include "PanelHudSave.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <map>

namespace copper::panel {

namespace {

using pl::modmenu::HudSnapElements;
using pl::modmenu::HudSnapGrid;
using pl::modmenu::HudSnapScreenCenter;

constexpr std::uint64_t kFnvOffset = 1469598103934665603ull;
constexpr std::uint64_t kFnvPrime = 1099511628211ull;

void HashBytes(std::uint64_t &hash, const void *data, std::size_t size) {
    const auto *bytes = static_cast<const unsigned char *>(data);
    for (std::size_t i = 0; i < size; ++i) {
        hash ^= bytes[i];
        hash *= kFnvPrime;
    }
}

void HashString(std::uint64_t &hash, const std::string &value) {
    HashBytes(hash, value.data(), value.size());
    const unsigned char separator = 0x1F;
    HashBytes(hash, &separator, 1);
}

void HashFloat(std::uint64_t &hash, float value) {
    std::uint32_t bits = 0;
    std::memcpy(&bits, &value, sizeof(bits));
    HashBytes(hash, &bits, sizeof(bits));
}

std::string LayoutKey(const HudEditorLayoutItem &item) {
    return (item.externalButton ? "button:" : "element:") + item.moduleId + "\x1F" + item.elementId;
}

std::uint64_t LayoutSignature(ViewContext &context) {
    std::uint64_t hash = kFnvOffset;
    for (const HudElement &element : context.registry.Elements()) {
        HashString(hash, element.moduleId);
        HashString(hash, element.elementId);
        HashString(hash, element.positionKeyX);
        HashString(hash, element.positionKeyY);
        HashFloat(hash, element.x);
        HashFloat(hash, element.y);
        HashFloat(hash, element.width);
        HashFloat(hash, element.height);
    }
    std::size_t index = 0;
    for (const auto &button : context.registry.Buttons()) {
        const auto rect = context.hud.LayoutButtonRect(button, context.ui.GetMetrics(), index);
        if (button.moduleEnabled && context.hud.ButtonRequested(button)) ++index;
        HashString(hash, button.moduleId);
        HashString(hash, button.id);
        HashString(hash, button.displayName);
        HashFloat(hash, rect.x);
        HashFloat(hash, rect.y);
        HashFloat(hash, rect.w);
        HashFloat(hash, rect.h);
    }
    return hash;
}

/** Rebuilds the layout from the registry; unsaved positions win when dirty. */
void RebuildLayout(ViewContext &context, HudEditorViewState &state) {
    std::map<std::string, Vec2> pending;
    if (state.dirty) {
        for (const HudEditorLayoutItem &item : state.items) {
            const auto key = LayoutKey(item);
            const auto saved = std::find_if(state.saved.begin(), state.saved.end(), [&](const auto &candidate) {
                return LayoutKey(candidate) == key;
            });
            if (saved != state.saved.end() &&
                HudPositionChanged({saved->x, saved->y}, {item.x, item.y})) {
                pending.emplace(key, Vec2{item.x, item.y});
            }
        }
    }

    std::vector<HudEditorLayoutItem> built;
    for (const HudElement &element : context.registry.Elements()) {
        const ModuleEntry *module = context.registry.FindModule(element.moduleId);
        if (module != nullptr && module->hideInHudEditor) {
            continue;
        }
        HudEditorLayoutItem item;
        item.moduleId = element.moduleId;
        item.elementId = element.elementId;
        item.displayName = element.displayName.empty() ? element.elementId : element.displayName;
        item.positionKeyX = element.positionKeyX.empty() ? std::string("hudPosX") : element.positionKeyX;
        item.positionKeyY = element.positionKeyY.empty() ? std::string("hudPosY") : element.positionKeyY;
        item.snapGroup = element.snapGroup;
        item.x = element.x;
        item.y = element.y;
        item.width = element.width;
        item.height = element.height;
        item.gridSize = element.gridSize;
        item.snapThreshold = element.snapThreshold > 0.0f ? element.snapThreshold : 12.0f;
        item.gridGap = element.gridGap;
        item.snapFlags = element.snapFlags;
        built.push_back(std::move(item));
    }

    std::size_t index = 0;
    for (const auto &button : context.registry.Buttons()) {
        const auto rect = context.hud.LayoutButtonRect(button, context.ui.GetMetrics(), index);
        if (button.moduleEnabled && context.hud.ButtonRequested(button)) ++index;
        const auto *module = context.registry.FindModule(button.moduleId);
        if (module && module->hideInHudEditor) continue;
        HudEditorLayoutItem item;
        item.externalButton = true;
        item.moduleId = button.moduleId;
        item.elementId = button.id;
        item.displayName = button.displayName.empty() ? button.id : button.displayName;
        item.x = rect.x;
        item.y = rect.y;
        item.width = rect.w;
        item.height = rect.h;
        built.push_back(std::move(item));
    }

    state.saved = built;
    state.dirty = false;
    for (auto &item : built) {
        const auto position = pending.find(LayoutKey(item));
        if (position != pending.end()) {
            state.dirty |= HudPositionChanged({item.x, item.y}, position->second);
            item.x = position->second.x;
            item.y = position->second.y;
        }
    }
    state.items = std::move(built);
    state.initialized = true;
}

struct SnapOutcome {
    float x = 0.0f;
    float y = 0.0f;
    bool guideVertical = false;
    bool guideHorizontal = false;
    float guideX = 0.0f;
    float guideY = 0.0f;
};

struct SnapCandidate {
    bool found = false;
    float delta = 0.0f;
    float guide = 0.0f;
    int priority = 99;
};

void Consider(SnapCandidate &best, float delta, float guide, int priority) {
    if (std::fabs(delta) < 0.0001f) {
        return;
    }
    const bool better = !best.found || std::fabs(delta) < std::fabs(best.delta) - 0.25f ||
                        (std::fabs(std::fabs(delta) - std::fabs(best.delta)) <= 0.25f && priority < best.priority);
    if (better) {
        best.found = true;
        best.delta = delta;
        best.guide = guide;
        best.priority = priority;
    }
}

SnapOutcome ResolveSnap(const HudEditorLayoutItem &item, const std::vector<HudEditorLayoutItem> &siblings,
                        float screenWidth, float screenHeight) {
    SnapOutcome outcome;
    outcome.x = item.x;
    outcome.y = item.y;

    const float threshold = std::max(item.snapThreshold, 4.0f);
    const bool snapGrid = (item.snapFlags & HudSnapGrid) != 0 && item.gridSize > 1.0f;
    const bool snapElements = (item.snapFlags & HudSnapElements) != 0;
    const bool snapCenter = (item.snapFlags & HudSnapScreenCenter) != 0;

    const float displayWidth = std::max(item.width, 1.0f);
    const float displayHeight = std::max(item.height, 1.0f);
    const float centerX = item.x + displayWidth * 0.5f;
    const float centerY = item.y + displayHeight * 0.5f;
    const float right = item.x + displayWidth;
    const float bottom = item.y + displayHeight;

    SnapCandidate bestX;
    SnapCandidate bestY;

    if (snapGrid) {
        const float gridX = std::round(item.x / item.gridSize) * item.gridSize;
        if (std::fabs(gridX - item.x) <= threshold) {
            Consider(bestX, gridX - item.x, gridX, 2);
        }
        const float gridY = std::round(item.y / item.gridSize) * item.gridSize;
        if (std::fabs(gridY - item.y) <= threshold) {
            Consider(bestY, gridY - item.y, gridY, 2);
        }
    }

    if (snapCenter) {
        const float targetX = (screenWidth - displayWidth) * 0.5f;
        if (std::fabs(targetX - item.x) <= threshold) {
            Consider(bestX, targetX - item.x, screenWidth * 0.5f, 0);
        }
        const float targetY = (screenHeight - displayHeight) * 0.5f;
        if (std::fabs(targetY - item.y) <= threshold) {
            Consider(bestY, targetY - item.y, screenHeight * 0.5f, 0);
        }
    }

    if (snapElements) {
        for (const HudEditorLayoutItem &other : siblings) {
            if (other.moduleId == item.moduleId && other.elementId == item.elementId) {
                continue;
            }
            if (!item.snapGroup.empty() && !other.snapGroup.empty() && item.snapGroup != other.snapGroup) {
                continue;
            }
            const float otherWidth = std::max(other.width, 1.0f);
            const float otherHeight = std::max(other.height, 1.0f);
            const float otherCenterX = other.x + otherWidth * 0.5f;
            const float otherCenterY = other.y + otherHeight * 0.5f;
            const float otherRight = other.x + otherWidth;
            const float otherBottom = other.y + otherHeight;
            const float gap = std::max(item.gridGap, 0.0f);

            const bool verticalOverlap = item.y < otherBottom + gap + threshold && other.y < bottom + gap + threshold;
            if (verticalOverlap) {
                Consider(bestX, other.x - item.x, other.x, 1);
                Consider(bestX, otherRight - right, otherRight, 1);
                Consider(bestX, otherCenterX - centerX, otherCenterX, 1);
                Consider(bestX, other.x - gap - right, other.x - gap, 1);
                Consider(bestX, otherRight + gap - item.x, otherRight + gap, 1);
            }

            const bool horizontalOverlap = item.x < otherRight + gap + threshold && other.x < right + gap + threshold;
            if (horizontalOverlap) {
                Consider(bestY, other.y - item.y, other.y, 1);
                Consider(bestY, otherBottom - bottom, otherBottom, 1);
                Consider(bestY, otherCenterY - centerY, otherCenterY, 1);
                Consider(bestY, other.y - gap - bottom, other.y - gap, 1);
                Consider(bestY, otherBottom + gap - item.y, otherBottom + gap, 1);
            }
        }
    }

    if (bestX.found) {
        outcome.x = item.x + bestX.delta;
        outcome.guideVertical = true;
        outcome.guideX = bestX.guide;
    }
    if (bestY.found) {
        outcome.y = item.y + bestY.delta;
        outcome.guideHorizontal = true;
        outcome.guideY = bestY.guide;
    }

    outcome.x = Clamp(outcome.x, 0.0f, std::max(0.0f, screenWidth - displayWidth));
    outcome.y = Clamp(outcome.y, 0.0f, std::max(0.0f, screenHeight - displayHeight));
    return outcome;
}

Rect EditorSafeArea(const Rect &window, const Metrics &metrics) {
    return Rect{window.x + metrics.insetLeft, window.y + metrics.insetTop,
                std::max(0.0f, window.w - metrics.insetLeft - metrics.insetRight),
                std::max(0.0f, window.h - metrics.insetTop - metrics.insetBottom)};
}

void DrawEditorChrome(ViewContext &context, const Rect &bar) {
    const Metrics &metrics = context.ui.GetMetrics();
    const Tokens &tokens = context.theme.Popup();
    Shadow shadow{Color{0.0f, 0.0f, 0.0f, 0.28f}, metrics.Dp(10.0f), 0.0f, metrics.Dp(3.0f)};
    context.ui.FillShadowed(bar, metrics.Dp(context.theme.Radius()), tokens.background.WithAlpha(0.86f), shadow);
}

Rect EditorElementRect(const HudEditorLayoutItem &item, const Metrics &metrics) {
    return Rect{item.x, item.y, std::max(item.width, metrics.Dp(26.0f)),
                std::max(item.height, metrics.Dp(26.0f))};
}

void DrawTopBar(ViewContext &context, HudEditorViewState &state, const Rect &window, bool *exitRequested) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Popup();
    const Rect safe = EditorSafeArea(window, metrics);
    const float margin = std::min(metrics.Dp(8.0f), safe.w * 0.025f);
    const float barWidth = std::min(safe.w - margin * 2.0f, metrics.Dp(490.0f));
    const float barHeight = metrics.Dp(48.0f);
    const Rect bar{safe.CenterX() - barWidth * 0.5f, safe.y + margin, barWidth, barHeight};
    DrawEditorChrome(context, bar);

    const float pad = metrics.Dp(5.0f);
    const float buttonsSize = metrics.Dp(38.0f);
    const float buttonsGap = metrics.Dp(4.0f);
    const float actionText = 11.5f;
    const float innerWidth = std::max(0.0f, bar.w - pad * 2.0f);
    const float labelWidth = std::max({ui.MeasureText(strings::kResetAll, actionText, 500),
                                      ui.MeasureText(strings::kSave, actionText, 500),
                                      ui.MeasureText(strings::kCancel, actionText, 500)}) + metrics.Dp(12.0f);
    const float iconAndLabel = labelWidth + metrics.Dp(actionText + 9.0f);
    const bool showIcons = innerWidth >= iconAndLabel * 3.0f + buttonsGap * 2.0f + metrics.Dp(84.0f);
    const float preferred = showIcons ? iconAndLabel : std::max(labelWidth, buttonsSize);
    const float buttonWidth = std::min(preferred, std::max(0.0f, (innerWidth - buttonsGap * 2.0f) / 3.0f));
    const float buttonsWidth = buttonWidth * 3.0f + buttonsGap * 2.0f;
    const Rect buttons{bar.Right() - pad - buttonsWidth, bar.CenterY() - buttonsSize * 0.5f, buttonsWidth, buttonsSize};
    const Rect textArea{bar.x + pad + metrics.Dp(4.0f), bar.y + pad,
                        std::max(0.0f, buttons.x - bar.x - pad - metrics.Dp(12.0f)), bar.h - pad * 2.0f};
    if (textArea.w > metrics.Dp(30.0f)) {
        const bool showHint = textArea.w >= metrics.Dp(84.0f);
        const Rect titleBox{textArea.x, textArea.y, textArea.w, showHint ? textArea.h * 0.52f : textArea.h};
        ui.DrawTextInBox(strings::kTabHudEditor, titleBox, 12.5f, state.dirty && !showHint ? tokens.warning : tokens.onSurface, 600);
        if (showHint) {
            ui.DrawTextInBox(state.dirty ? strings::kHudUnsaved : strings::kHudEditorHint,
                             Rect{textArea.x, titleBox.Bottom(), textArea.w, textArea.h - titleBox.h},
                             10.0f, state.dirty ? tokens.warning : tokens.onSurfaceVariant, 400);
        }
    }
    const auto action = [&](const Rect &rect, const char *id, const char *label, Icon icon,
                            const Color &fill, const Color &ink, bool enabled = true) {
        const float radius = metrics.Dp(context.theme.ElementRadius());
        if (rect.w < ui.MeasureText(label, actionText, 500) + metrics.Dp(6.0f)) {
            return ui.IconButton(rect, ui.Id(id), icon, ink, radius, fill, enabled);
        }
        return ui.Button(rect, ui.Id(id), label, showIcons ? icon : Icon::Count, fill, ink, radius, actionText, enabled);
    };

    ui.PushScope("hud.editor.top");
    const Rect resetRect{buttons.x, buttons.y, buttonWidth, buttonsSize};
    const Rect saveRect{resetRect.Right() + buttonsGap, buttons.y, buttonWidth, buttonsSize};
    const Rect closeRect{saveRect.Right() + buttonsGap, buttons.y, buttonWidth, buttonsSize};

    if (action(resetRect, "reset", strings::kResetAll, Icon::RotateCcw, tokens.surface, tokens.onSurfaceVariant)) {
        bool any = false;
        for (HudEditorLayoutItem &item : state.items) {
            item.x = (window.w - item.width) * 0.5f;
            item.y = (window.h - item.height) * 0.5f;
            any = true;
        }
        state.dirty = any;
        state.guideVertical = false;
        state.guideHorizontal = false;
        if (any) {
            ui.Notify("hud.reset", strings::kHudReset, strings::kHudEditorHint, Icon::Crosshair);
        }
    }

    if (action(saveRect, "save", strings::kSave, Icon::Save, state.dirty ? tokens.accent : tokens.surface,
               state.dirty ? tokens.onAccent : tokens.onSurfaceVariant, state.dirty)) {
        HudSave save;
        for (const auto &item : state.items) {
            const auto saved = std::find_if(state.saved.begin(), state.saved.end(), [&](const auto &candidate) {
                return LayoutKey(candidate) == LayoutKey(item);
            });
            const Vec2 position{item.x, item.y};
            if (saved != state.saved.end() && !HudPositionChanged({saved->x, saved->y}, position)) continue;
            if (item.externalButton) {
                save.Button(item.elementId, position);
            } else {
                save.Element(item.moduleId, item.positionKeyX, item.positionKeyY, position);
            }
        }
        if (!save.Commit(context.prefs, context.store, context.hud, context.registry)) {
            ui.Notify("hud.save_failed", strings::kHudSaveFailed, "", Icon::TriangleAlert);
        } else {
            state.saved = state.items;
            state.dirty = false;
            if (!save.Empty()) ui.Notify("hud.saved", strings::kHudSaved, "", Icon::CircleCheck);
        }
    }

    if (action(closeRect, "close", strings::kCancel, Icon::X, tokens.surface, tokens.onSurfaceVariant)) {
        if (state.dirty) {
            ui.Notify("hud.canceled", strings::kHudCanceled, "", Icon::Info);
            state.dirty = false;
            state.items = state.saved;
        }
        *exitRequested = true;
    }
    ui.PopScope();

    // Blocks the whole bar so a press on empty bar space never reaches an element
    // that happens to sit underneath.
    (void)ui.PressedInside(bar, ui.Id("hud.editor.top.bar"));
}

void DrawBottomBar(ViewContext &context, const Rect &window) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Popup();
    const Rect safe = EditorSafeArea(window, metrics);
    const float margin = std::min(metrics.Dp(8.0f), safe.w * 0.025f);
    const float barWidth = std::min(safe.w - margin * 2.0f, metrics.Dp(310.0f));
    const float barHeight = metrics.Dp(42.0f);
    const Rect bar{safe.CenterX() - barWidth * 0.5f, safe.Bottom() - margin - barHeight, barWidth, barHeight};
    DrawEditorChrome(context, bar);

    const float pad = metrics.Dp(8.0f);
    const float labelWidth = std::min(bar.w * 0.32f, ui.MeasureText(strings::kHudButtonSize, 11.5f, 500) + metrics.Dp(6.0f));
    const Rect labelRect{bar.x + pad, bar.y, labelWidth, bar.h};
    ui.DrawTextInBox(strings::kHudButtonSize, labelRect, 11.5f, tokens.onSurfaceVariant, 500);

    const float valueWidth = std::min(metrics.Dp(30.0f), bar.w * 0.15f);
    const Rect sliderRect{labelRect.Right() + metrics.Dp(4.0f), bar.CenterY() - metrics.Dp(18.0f),
                          std::max(0.0f, bar.Right() - pad - valueWidth - labelRect.Right() - metrics.Dp(8.0f)), metrics.Dp(36.0f)};

    ui.PushScope("hud.editor.bottom");
    float size = static_cast<float>(context.prefs.buttonSize);
    float next = size;
    if (sliderRect.w >= metrics.Dp(24.0f) && ui.Slider(sliderRect, ui.Id("buttonSize"), size, 32.0f, 76.0f, 1.0f, &next, tokens)) {
        context.prefs.buttonSize = ClampInt(static_cast<int>(std::lround(next)), 32, 76);
        PersistPrefs(context);
    }
    ui.PopScope();

    const Rect valueRect{bar.Right() - pad - valueWidth, bar.y, valueWidth, bar.h};
    ui.DrawTextInBox(std::to_string(context.prefs.buttonSize), valueRect, 12.0f, tokens.onSurface, 600,
                     TextAlign::Right);

    (void)ui.PressedInside(bar, ui.Id("hud.editor.bottom.bar"));
}

void DrawElementBox(ViewContext &context, const HudEditorLayoutItem &item, const Rect &window, bool selected) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Popup();
    const Rect box = EditorElementRect(item, metrics);
    const float radius = metrics.Dp(context.theme.ElementRadius());
    const Color fill = selected ? tokens.accent.WithAlpha(0.22f) : tokens.background.WithAlpha(0.15f);
    ui.FillRounded(box, radius, fill);
    // A single low-contrast hairline locates each hit area; selection uses tint and one grip.
    ui.StrokeRounded(box, radius, selected ? tokens.accent : tokens.onSurfaceVariant.WithAlpha(0.37f), metrics.Dp(0.8f));
    if (!selected) return;
    const float gripWidth = std::min(box.w * 0.5f, metrics.Dp(18.0f));
    const float gripHeight = metrics.Dp(3.0f);
    ui.FillRounded(Rect{box.CenterX() - gripWidth * 0.5f, box.y + metrics.Dp(4.0f), gripWidth, gripHeight},
                   gripHeight * 0.5f, tokens.accent);

    // Label pill, kept inside the window and flipped below the box near the top.
    const Rect safe = EditorSafeArea(window, metrics);
    const float labelHeight = metrics.Dp(22.0f);
    const float textWidth = ui.MeasureText(item.displayName, 10.5f, 500);
    const float labelWidth = std::min(textWidth + metrics.Dp(18.0f), std::max(0.0f, safe.w - metrics.Dp(8.0f)));
    const float labelX = Clamp(box.x, safe.x, std::max(safe.x, safe.Right() - labelWidth));
    float labelY = box.y - labelHeight - metrics.Dp(4.0f);
    if (labelY < safe.y) {
        labelY = box.Bottom() + metrics.Dp(4.0f);
    }
    labelY = Clamp(labelY, safe.y, std::max(safe.y, safe.Bottom() - labelHeight));
    const Rect label{labelX, labelY, labelWidth, labelHeight};

    Shadow shadow;
    shadow.color = Color{0.0f, 0.0f, 0.0f, 0.35f};
    shadow.blur = metrics.Dp(8.0f);
    shadow.offsetY = metrics.Dp(2.0f);
    ui.FillShadowed(label, labelHeight * 0.5f, tokens.background.WithAlpha(0.90f), shadow);
    ui.DrawTextInBox(item.displayName, label.Inset(metrics.Dp(9.0f), 0.0f), 10.5f, tokens.onSurface,
                     500, TextAlign::Center);
}

} // namespace

bool DrawHudEditorView(ViewContext &context, HudEditorViewState &state, const Rect &window) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();

    const std::uint64_t signature = LayoutSignature(context);
    if (!state.initialized) {
        state.signature = signature;
        RebuildLayout(context, state);
    } else if (state.draggingKey.empty() && signature != state.signature) {
        state.signature = signature;
        RebuildLayout(context, state);
    }

    // The editor owns every touch that lands anywhere in the window.
    ui.AddRegion(window);

    // The editor is a workspace, not a menu: always darken the game enough that
    // element outlines stay readable even when the user set a low panel dim.
    const float dim = Clamp(static_cast<float>(context.prefs.dim) / 100.0f, 0.10f, 0.32f);
    if (dim > 0.001f) {
        ui.FillRounded(window, 0.0f, Color{0.0f, 0.0f, 0.0f, dim});
    }

    const Pointer &pointer = ui.PointerState();

    // While a drag is active the element box follows the finger immediately.
    if (!state.draggingKey.empty()) {
        if (pointer.down || pointer.released) {
            HudEditorLayoutItem *dragged = nullptr;
            for (HudEditorLayoutItem &item : state.items) {
                if (LayoutKey(item) == state.draggingKey) {
                    dragged = &item;
                    break;
                }
            }
            if (dragged != nullptr) {
                const SnapOutcome snap = ResolveSnap(
                    HudEditorLayoutItem{dragged->moduleId, dragged->elementId, dragged->displayName,
                                        dragged->positionKeyX, dragged->positionKeyY, dragged->snapGroup,
                                        state.dragStartItem.x + (pointer.position.x - state.dragStartPointer.x),
                                        state.dragStartItem.y + (pointer.position.y - state.dragStartPointer.y),
                                        dragged->width, dragged->height, dragged->gridSize, dragged->snapThreshold,
                                        dragged->gridGap, dragged->snapFlags, dragged->externalButton},
                    state.items, window.w, window.h);
                dragged->x = snap.x;
                dragged->y = snap.y;
                state.guideVertical = snap.guideVertical;
                state.guideHorizontal = snap.guideHorizontal;
                state.guideX = snap.guideX;
                state.guideY = snap.guideY;
            }
        }
        if (!pointer.down) {
            const HudEditorLayoutItem *saved = nullptr;
            for (const HudEditorLayoutItem &candidate : state.saved) {
                if (LayoutKey(candidate) == state.draggingKey) {
                    saved = &candidate;
                    break;
                }
            }
            for (HudEditorLayoutItem &item : state.items) {
                if (LayoutKey(item) != state.draggingKey) {
                    continue;
                }
                if (pointer.cancelled || !pointer.released) {
                    item.x = state.dragStartItem.x;
                    item.y = state.dragStartItem.y;
                    break;
                }
                if (saved != nullptr &&
                    HudPositionChanged({saved->x, saved->y}, {item.x, item.y})) {
                    state.dirty = true;
                }
                break;
            }
            state.draggingKey.clear();
            state.guideVertical = false;
            state.guideHorizontal = false;
        }
    }

    // Keep canvas and chrome in separate render segments: alpha text from the
    // canvas must not bleed through controls drawn later in the frame.
    ui.PushContentClip(window);
    for (const HudEditorLayoutItem &item : state.items) {
        DrawElementBox(context, item, window, LayoutKey(item) == state.selectedKey);
    }

    const Tokens &tokens = context.theme.Popup();
    if (state.guideVertical) {
        ui.DrawLine(Vec2{state.guideX, window.y}, Vec2{state.guideX, window.Bottom()},
                    tokens.accent.WithAlpha(0.65f), metrics.Dp(1.0f));
    }
    if (state.guideHorizontal) {
        ui.DrawLine(Vec2{window.x, state.guideY}, Vec2{window.Right(), state.guideY},
                    tokens.accent.WithAlpha(0.65f), metrics.Dp(1.0f));
    }
    ui.PopContentClip();

    bool exitRequested = false;
    DrawTopBar(context, state, window, &exitRequested);
    DrawBottomBar(context, window);

    if (!state.draggingKey.empty()) {
        const HudEditorLayoutItem *dragged = nullptr;
        for (const HudEditorLayoutItem &item : state.items) {
            if (LayoutKey(item) == state.draggingKey) {
                dragged = &item;
                break;
            }
        }
        if (dragged != nullptr) {
            const Rect safe = EditorSafeArea(window, metrics);
            const float chipWidth = std::min(safe.w, metrics.Dp(128.0f));
            const float chipHeight = metrics.Dp(26.0f);
            const Rect chip{safe.CenterX() - chipWidth * 0.5f,
                            safe.y + metrics.Dp(60.0f), chipWidth, chipHeight};
            Shadow shadow;
            shadow.color = Color{0.0f, 0.0f, 0.0f, 0.3f};
            shadow.blur = metrics.Dp(10.0f);
            shadow.offsetY = metrics.Dp(3.0f);
            ui.FillShadowed(chip, chipHeight * 0.5f, tokens.background.WithAlpha(0.86f), shadow);
            const std::string coordinates =
                FormatInt(static_cast<int>(std::lround(dragged->x))) + " , " + FormatInt(static_cast<int>(std::lround(dragged->y)));
            ui.DrawTextInBox(coordinates, chip, 11.5f, tokens.onSurface, 500, TextAlign::Center);
        }
    }

    // Press start: the chrome had its chance above, so whatever is left can
    // begin a drag. Iterating backwards picks the top-most box first.
    if (state.draggingKey.empty() && pointer.pressed) {
        for (auto it = state.items.rbegin(); it != state.items.rend(); ++it) {
            const Rect box = EditorElementRect(*it, metrics);
            ui.PushScope("hud.editor.element");
            const std::uint64_t id = ui.Id(LayoutKey(*it));
            if (ui.Claim(box, id)) {
                state.draggingKey = LayoutKey(*it);
                state.selectedKey = state.draggingKey;
                state.dragStartPointer = pointer.position;
                state.dragStartItem = Vec2{it->x, it->y};
                state.guideVertical = false;
                state.guideHorizontal = false;
                ui.PopScope();
                break;
            }
            ui.PopScope();
        }
    }

    if (state.items.empty()) {
        const float cardWidth = std::min(window.w - metrics.Dp(48.0f), metrics.Dp(340.0f));
        const float cardHeight = metrics.Dp(150.0f);
        const Rect card{(window.w - cardWidth) * 0.5f, (window.h - cardHeight) * 0.5f, cardWidth, cardHeight};
        ui.FillRounded(card, metrics.Dp(context.theme.Radius()), context.theme.Popup().background);
        const Rect iconRect{card.CenterX() - metrics.Dp(14.0f), card.y + metrics.Dp(24.0f), metrics.Dp(28.0f),
                            metrics.Dp(28.0f)};
        ui.DrawIcon(Icon::PencilRuler, iconRect, tokens.onSurfaceVariant);
        ui.DrawTextInBox(strings::kHudNoElements,
                         Rect{card.x + metrics.Dp(16.0f), iconRect.Bottom() + metrics.Dp(12.0f),
                              card.w - metrics.Dp(32.0f), metrics.Dp(24.0f)},
                         13.5f, tokens.onSurface, 600, TextAlign::Center);
        ui.DrawTextInBox(strings::kHudNoElementsHint,
                         Rect{card.x + metrics.Dp(16.0f), iconRect.Bottom() + metrics.Dp(36.0f),
                              card.w - metrics.Dp(32.0f), metrics.Dp(20.0f)},
                         11.0f, tokens.onSurfaceVariant, 400, TextAlign::Center);
    }

    return exitRequested;
}

} // namespace copper::panel
