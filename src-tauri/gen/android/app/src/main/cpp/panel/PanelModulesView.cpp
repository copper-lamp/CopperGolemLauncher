// Modules list view.

#include "PanelViews.h"

#include <algorithm>
#include <cmath>
#include <map>

#include "PanelLog.h"

namespace copper::panel {

namespace {

struct PlacedItem {
    enum class Kind { GroupHeader, Module, Failure } kind = Kind::Module;
    Rect rect;
    const ModuleEntry *module = nullptr;
    const LoadFailure *failure = nullptr;
    std::string groupName;
    bool favorite = false;
};

std::string GroupNameFor(const ModuleEntry &module) {
    return module.modId.empty() ? std::string(strings::kGroupBuiltin) : module.modId;
}

bool MatchesSearch(const ModuleEntry &module, const std::string &query) {
    if (query.empty()) {
        return true;
    }
    return ContainsIgnoreCase(module.name, query) || ContainsIgnoreCase(module.description, query) ||
           ContainsIgnoreCase(module.id, query) || ContainsIgnoreCase(module.modId, query) ||
           ContainsIgnoreCase(GroupNameFor(module), query);
}

bool MatchesFilter(const ModuleEntry &module, const PanelPrefs &prefs, int filter) {
    switch (filter) {
    case 1:
        return prefs.IsFavorite(module.id);
    case 2:
        return module.enabled;
    case 3:
        return module.builtin;
    case 4:
        return !module.builtin;
    default:
        return true;
    }
}

void DrawModuleCard(ViewContext &context, ModulesViewState &state, const ModuleEntry &module, const Rect &rect,
                    bool favorite) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    const float radius = metrics.Dp(context.theme.ElementRadius());
    const float pad = metrics.Dp(10.0f);
    const float toggleW = metrics.Dp(42.0f);
    const float toggleH = metrics.Dp(24.0f);
    const float iconButton = metrics.Dp(24.0f);
    const float gap = metrics.Dp(6.0f);

    ui.PushScope(module.id.c_str());

    const std::uint64_t cardId = ui.Id("card");
    const std::uint64_t starId = ui.Id("star");
    const std::uint64_t gearId = ui.Id("gear");
    const std::uint64_t toggleId = ui.Id("toggle");

    // The star and gear are drawn first so a press on them is claimed before
    // the card body can claim it.
    const Rect starRect{rect.Right() - pad - toggleW - gap - iconButton, rect.CenterY() - iconButton * 0.5f, iconButton,
                        iconButton};
    const bool hasConfig = context.registry.HasConfig(module);
    const Rect gearRect{starRect.x - gap - iconButton, starRect.y, iconButton, iconButton};

    const float press = ui.PressAmount(cardId, rect);
    const Rect draw = ScaledAroundCenter(rect, 1.0f - 0.015f * press);
    ui.FillRounded(draw, radius, tokens.surface);
    if (press > 0.01f) {
        ui.FillRounded(draw, radius, context.theme.ContentIsLight() ? Color{0.0f, 0.0f, 0.0f, 0.06f * press}
                                                                     : Color{1.0f, 1.0f, 1.0f, 0.07f * press});
    }

    const float favoriteScale = ui.Animate(starId, favorite ? 1.0f : 0.0f, springs::kFavorite);
    if (ui.IconButton(starRect, starId, Icon::Star, Color::Mix(tokens.onSurfaceDisabled, tokens.warning, favoriteScale),
                      radius, Color{}, true)) {
        context.prefs.ToggleFavorite(module.id);
        PersistPrefs(context);
    }
    if (hasConfig) {
        if (ui.IconButton(gearRect, gearId, Icon::Cog, tokens.onSurfaceVariant, radius, Color{}, true)) {
            state.configModuleId = module.id;
            ui.PopScope();
            return;
        }
    }

    const Rect toggleRect{rect.Right() - pad - toggleW, rect.CenterY() - toggleH * 0.5f, toggleW, toggleH};
    bool enabled = module.enabled;
    if (ui.Toggle(toggleRect, toggleId, &enabled, tokens)) {
        const bool applied = context.registry.SetModuleEnabled(module.id, enabled);
        if (applied != enabled) {
            ui.Notify("module.toggle", "切换失败", strings::kToggleFailed, Icon::TriangleAlert);
        }
    }

    if (ui.Clicked(rect, cardId)) {
        const bool target = !module.enabled;
        const bool applied = context.registry.SetModuleEnabled(module.id, target);
        if (applied != target) {
            ui.Notify("module.toggle", "切换失败", strings::kToggleFailed, Icon::TriangleAlert);
        }
    }
    if (ui.LongPressed(rect, cardId)) {
        state.infoModuleId = module.id;
        state.infoOpen = true;
    }

    const float controlsWidth = pad + toggleW + gap + iconButton + (hasConfig ? gap + iconButton : 0.0f);
    const Rect textArea{rect.x + pad, rect.y + metrics.Dp(8.0f), rect.w - pad - controlsWidth,
                        rect.h - metrics.Dp(16.0f)};
    const Rect nameBox{textArea.x, textArea.y, textArea.w, textArea.h * 0.55f};
    const Rect descriptionBox{textArea.x, textArea.y + textArea.h * 0.55f, textArea.w, textArea.h * 0.45f};
    ui.DrawTextInBox(module.name, nameBox, 13.0f, tokens.onSurface, 500);
    const std::string subtitle = context.prefs.compactMode && !module.builtin && module.description.empty()
                                     ? GroupNameFor(module)
                                     : module.description;
    if (!subtitle.empty()) {
        ui.DrawTextInBox(subtitle, descriptionBox, 11.0f, tokens.onSurfaceVariant, 400);
    } else if (context.prefs.compactMode && !module.builtin) {
        ui.DrawTextInBox(GroupNameFor(module), descriptionBox, 11.0f, tokens.onSurfaceVariant, 400);
    }

    ui.PopScope();
}

} // namespace

void DrawModulesView(ViewContext &context, ModulesViewState &state, const Rect &content) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    const float pad = metrics.Dp(12.0f);
    const Rect inner = content.Inset(pad);
    const float gap = metrics.Dp(8.0f);

    ui.PushScope("modules");

    // ---- search row
    const float searchHeight = metrics.Dp(38.0f);
    const float countWidth = metrics.Dp(58.0f);
    const Rect searchRect{inner.x, inner.y, inner.w - countWidth - gap, searchHeight};
    ui.TextField(searchRect, ui.Id("search"), &state.search, strings::kSearchPlaceholder, false, tokens, Icon::Search);
    if (!state.search.empty()) {
        const float clearSize = metrics.Dp(28.0f);
        const Rect clearRect{searchRect.Right() - clearSize - metrics.Dp(4.0f), searchRect.CenterY() - clearSize * 0.5f,
                             clearSize, clearSize};
        if (ui.IconButton(clearRect, ui.Id("clear"), Icon::X, tokens.onSurfaceVariant, metrics.Dp(14.0f), Color{}, true)) {
            state.search.clear();
        }
    }

    // ---- filter chips
    const float chipHeight = metrics.Dp(28.0f);
    const float chipsY = searchRect.Bottom() + gap;
    const std::vector<std::string> labels = {strings::kFilterAll, strings::kFilterFavorites, strings::kFilterEnabled,
                                             strings::kFilterInbuilt, strings::kFilterExternal};
    std::vector<float> chipWidths;
    chipWidths.reserve(labels.size());
    float totalWidth = 0.0f;
    for (const std::string &label : labels) {
        const float width = ui.MeasureText(label, 12.0f, 500) + metrics.Dp(24.0f);
        chipWidths.push_back(width);
        totalWidth += width;
    }
    totalWidth += gap * static_cast<float>(labels.size() - 1);
    const float available = inner.w;
    const float chipScale = totalWidth > available ? available / totalWidth : 1.0f;
    float chipX = inner.x;
    for (std::size_t index = 0; index < labels.size(); ++index) {
        const Rect chipRect{chipX, chipsY, chipWidths[index] * chipScale, chipHeight};
        if (ui.Chip(chipRect, ui.Id("chip") + index, labels[index], state.filter == static_cast<int>(index), tokens)) {
            state.filter = static_cast<int>(index);
        }
        chipX += chipRect.w + gap;
    }

    // ---- collect visible modules
    const std::string query = TrimAscii(state.search);
    std::map<std::string, std::vector<const ModuleEntry *>> groups;
    std::vector<const ModuleEntry *> ordered;
    std::size_t totalCount = 0;
    for (const ModuleEntry &module : context.registry.Modules()) {
        ++totalCount;
        if (!MatchesFilter(module, context.prefs, state.filter) || !MatchesSearch(module, query)) {
            continue;
        }
        groups[GroupNameFor(module)].push_back(&module);
    }

    const Rect viewport{inner.x, chipsY + chipHeight + gap, inner.w, inner.Bottom() - (chipsY + chipHeight + gap)};
    const Rect listArea = ui.ScrollContent(viewport);
    const int columns = context.prefs.compactMode
                            ? 1
                            : ClampInt(static_cast<int>(std::floor((listArea.w + gap) / metrics.Dp(260.0f))), 1, 4);
    const float cardWidth = (listArea.w - gap * static_cast<float>(columns - 1)) / static_cast<float>(columns);
    const float cardHeight = metrics.Dp(60.0f);
    const float headerHeight = metrics.Dp(24.0f);

    std::vector<PlacedItem> placed;
    float cursorY = listArea.y;
    float cursorX = listArea.x;
    int column = 0;

    // Load failures are listed first so a broken mod is never silent.
    for (const LoadFailure &failure : context.registry.LoadFailures()) {
        PlacedItem item;
        item.kind = PlacedItem::Kind::Failure;
        item.failure = &failure;
        item.rect = Rect{listArea.x, cursorY, listArea.w, metrics.Dp(48.0f)};
        placed.push_back(item);
        cursorY += metrics.Dp(48.0f) + gap;
    }

    std::vector<std::string> groupNames;
    groupNames.reserve(groups.size());
    for (const auto &entry : groups) {
        groupNames.push_back(entry.first);
    }
    std::sort(groupNames.begin(), groupNames.end(), [](const std::string &left, const std::string &right) {
        const bool leftBuiltin = left == strings::kGroupBuiltin;
        const bool rightBuiltin = right == strings::kGroupBuiltin;
        if (leftBuiltin != rightBuiltin) {
            return leftBuiltin;
        }
        return ToLowerAscii(left) < ToLowerAscii(right);
    });

    for (const std::string &groupName : groupNames) {
        std::vector<const ModuleEntry *> modules = groups[groupName];
        std::stable_sort(modules.begin(), modules.end(), [&](const ModuleEntry *left, const ModuleEntry *right) {
            const bool leftFavorite = context.prefs.IsFavorite(left->id);
            const bool rightFavorite = context.prefs.IsFavorite(right->id);
            if (leftFavorite != rightFavorite) {
                return leftFavorite;
            }
            return ToLowerAscii(left->name) < ToLowerAscii(right->name);
        });

        if (!context.prefs.compactMode && groups.size() > 1) {
            if (column != 0) {
                cursorY += cardHeight + gap;
                column = 0;
                cursorX = listArea.x;
            }
            PlacedItem header;
            header.kind = PlacedItem::Kind::GroupHeader;
            header.groupName = groupName;
            header.rect = Rect{listArea.x, cursorY, listArea.w, headerHeight};
            placed.push_back(header);
            cursorY += headerHeight + metrics.Dp(2.0f);
        }

        for (const ModuleEntry *module : modules) {
            if (column >= columns) {
                column = 0;
                cursorX = listArea.x;
                cursorY += cardHeight + gap;
            }
            PlacedItem item;
            item.kind = PlacedItem::Kind::Module;
            item.module = module;
            item.favorite = context.prefs.IsFavorite(module->id);
            item.groupName = groupName;
            item.rect = Rect{cursorX, cursorY, cardWidth, cardHeight};
            placed.push_back(item);
            cursorX += cardWidth + gap;
            ++column;
        }
        if (column != 0) {
            cursorY += cardHeight + gap;
            column = 0;
            cursorX = listArea.x;
        }
    }

    const float contentHeight = placed.empty() ? 0.0f : cursorY - listArea.y;
    float offset = 0.0f;
    ui.ScrollArea(viewport, ui.Id("list"), contentHeight, &offset);

    const Rect countBox{inner.Right() - countWidth, searchRect.y, countWidth, searchHeight};
    std::size_t visibleCount = 0;
    for (const auto &entry : groups) {
        visibleCount += entry.second.size();
    }
    ui.DrawTextInBox(std::to_string(visibleCount) + " / " + std::to_string(totalCount), countBox, 11.5f,
                     tokens.onSurfaceVariant, 500, TextAlign::Right);

    ui.PushContentClip(listArea);
    for (const PlacedItem &item : placed) {
        const Rect target = item.rect.Offset(0.0f, -offset);
        if (target.Bottom() < listArea.y || target.y > listArea.Bottom()) {
            continue;
        }
        switch (item.kind) {
        case PlacedItem::Kind::GroupHeader:
            ui.DrawTextInBox(item.groupName, target, 11.0f, tokens.onSurfaceVariant, 700);
            break;
        case PlacedItem::Kind::Failure: {
            ui.FillRounded(target, metrics.Dp(context.theme.ElementRadius()), tokens.surface);
            ui.DrawIcon(Icon::TriangleAlert, Rect{target.x + metrics.Dp(10.0f), target.CenterY() - metrics.Dp(9.0f),
                                                  metrics.Dp(18.0f), metrics.Dp(18.0f)},
                        tokens.negative);
            const Rect textBox{target.x + metrics.Dp(36.0f), target.y, target.w - metrics.Dp(48.0f), target.h};
            ui.DrawTextInBox(std::string(item.failure->modId) + " · " + strings::kLoadFailed, textBox, 12.0f,
                             tokens.onSurface, 500);
            const Rect reasonBox{textBox.x, textBox.y + textBox.h * 0.5f, textBox.w, textBox.h * 0.5f};
            ui.DrawTextInBox(item.failure->reason, reasonBox, 10.5f, tokens.onSurfaceVariant, 400);
            break;
        }
        case PlacedItem::Kind::Module:
            DrawModuleCard(context, state, *item.module, target, item.favorite);
            break;
        }
    }
    ui.PopContentClip();
    ui.DrawScrollbar(viewport, offset, contentHeight, tokens);

    if (placed.empty()) {
        const char *message = strings::kEmptyNoMods;
        if (!query.empty()) {
            message = strings::kEmptyNoMatches;
        } else if (state.filter == 1) {
            message = strings::kEmptyNoFavorites;
        } else if (state.filter == 2) {
            message = strings::kEmptyNoEnabled;
        }
        ui.DrawTextInBox(message, listArea, 13.0f, tokens.onSurfaceVariant, 400, TextAlign::Center);
    }

    ui.PopScope();
}

void DrawModuleInfoDialog(ViewContext &context, ModulesViewState &state) {
    if (!state.infoOpen) {
        return;
    }
    const ModuleEntry *module = context.registry.FindModule(state.infoModuleId);
    if (module == nullptr) {
        state.infoOpen = false;
        return;
    }

    Ui &ui = context.ui;
    Renderer &renderer = ui.GetRenderer();
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Popup();

    renderer.PushLayer();
    const Rect screen{0.0f, 0.0f, static_cast<float>(metrics.width), static_cast<float>(metrics.height)};
    ui.AddRegion(screen);
    ui.FillRounded(screen, 0.0f, Color{0.0f, 0.0f, 0.0f, 0.45f});

    const float width = std::min(metrics.Dp(360.0f), static_cast<float>(metrics.width) - metrics.Dp(48.0f));
    const float height = metrics.Dp(260.0f);
    const Rect card{(static_cast<float>(metrics.width) - width) * 0.5f,
                    (static_cast<float>(metrics.height) - height) * 0.5f, width, height};

    Shadow shadow;
    shadow.color = Color{0.0f, 0.0f, 0.0f, 0.42f};
    shadow.blur = metrics.Dp(28.0f);
    shadow.offsetY = metrics.Dp(10.0f);
    ui.FillShadowed(card, metrics.Dp(context.theme.Radius()), Color{0.0f, 0.0f, 0.0f, 0.0f}, shadow);
    ui.FillRounded(card, metrics.Dp(context.theme.Radius()), tokens.background);

    const float pad = metrics.Dp(16.0f);
    const Rect inner = card.Inset(pad);
    ui.DrawTextInBox(module->name, Rect{inner.x, inner.y, inner.w - metrics.Dp(36.0f), metrics.Dp(24.0f)}, 15.0f,
                     tokens.onSurface, 500);
    if (ui.IconButton(Rect{inner.Right() - metrics.Dp(28.0f), inner.y, metrics.Dp(28.0f), metrics.Dp(28.0f)},
                      ui.Id("info.close"), Icon::X, tokens.onSurfaceVariant, metrics.Dp(14.0f), Color{}, true)) {
        state.infoOpen = false;
        renderer.PopLayer();
        return;
    }

    float y = inner.y + metrics.Dp(30.0f);
    const auto drawLine = [&](const std::string &label, const std::string &value) {
        const Rect row{inner.x, y, inner.w, metrics.Dp(20.0f)};
        ui.DrawTextInBox(label, Rect{row.x, row.y, metrics.Dp(72.0f), row.h}, 11.0f, tokens.onSurfaceVariant, 500);
        ui.DrawTextInBox(value, Rect{row.x + metrics.Dp(76.0f), row.y, row.w - metrics.Dp(76.0f), row.h}, 11.0f,
                         tokens.onSurface, 400);
        y += metrics.Dp(22.0f);
    };
    drawLine("模块 ID", module->id);
    drawLine("所属模组", module->modId.empty() ? std::string(strings::kGroupBuiltin) : module->modId);
    drawLine("状态", module->enabled ? "已启用" : "已停用");
    drawLine("配置项", context.registry.HasConfig(*module) ? "有" : "无");

    const Rect descriptionBox{inner.x, y + metrics.Dp(4.0f), inner.w, inner.Bottom() - y - metrics.Dp(44.0f)};
    if (!module->description.empty()) {
        ui.DrawTextInBox(module->description, descriptionBox, 11.5f, tokens.onSurfaceVariant, 400);
    }

    const float buttonWidth = metrics.Dp(96.0f);
    const Rect closeRect{inner.Right() - buttonWidth, inner.Bottom() - metrics.Dp(34.0f), buttonWidth, metrics.Dp(34.0f)};
    if (ui.Button(closeRect, ui.Id("info.ok"), strings::kConfirm, Icon::Count, tokens.accent, tokens.onAccent,
                  metrics.Dp(context.theme.ElementRadius()), 12.5f)) {
        state.infoOpen = false;
    }

    renderer.PopLayer();
}

} // namespace copper::panel
