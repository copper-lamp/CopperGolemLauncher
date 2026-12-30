// Per-module configuration view: V1 config entries and V2 schema nodes.

#include "PanelViews.h"
#include "PanelLayout.h"

#include <algorithm>
#include <cmath>
#include <cstdio>
#include <unordered_map>

#include "PanelJson.h"
#include "PanelLog.h"

namespace copper::panel {

namespace {

constexpr float kRowHeightDp = 48.0f;
constexpr float kSectionHeightDp = 34.0f;

bool IsTruthy(const std::string &value) {
    return value == "true" || value == "1" || value == "yes" || value == "on";
}

std::vector<std::string> ParseListValue(const std::string &value) {
    static std::unordered_map<std::string, std::vector<std::string>> cache;
    const auto cached = cache.find(value);
    if (cached != cache.end()) {
        return cached->second;
    }
    std::vector<std::string> items;
    JsonValue parsed;
    if (!value.empty() && value.front() == '[' && JsonValue::Parse(value, parsed) && parsed.IsArray()) {
        for (const JsonValue &item : parsed.Items()) {
            if (item.IsString()) {
                items.push_back(item.String());
            } else if (item.IsNumber()) {
                items.push_back(FormatFloat(static_cast<float>(item.Number())));
            }
        }
    } else if (value.find('|') != std::string::npos) {
        items = SplitString(value, '|');
    } else if (!value.empty()) {
        items = SplitString(value, ',');
    }
    if (cache.size() > 256) {
        cache.clear();
    }
    cache[value] = items;
    return items;
}

std::string FormatFloatFull(float value) {
    char buffer[40];
    std::snprintf(buffer, sizeof(buffer), "%.9g", static_cast<double>(value));
    return buffer;
}

std::uint32_t ParseColor(const std::string &value, std::uint32_t fallback) {
    std::string text = TrimAscii(value);
    if (text.empty()) {
        return fallback;
    }
    if (text[0] == '#') {
        text.erase(text.begin());
    }
    if (text.size() == 6) {
        text.insert(text.begin(), 'F');
        text.insert(text.begin(), 'F');
    }
    if (text.size() != 8) {
        return fallback;
    }
    char *end = nullptr;
    const unsigned long parsed = std::strtoul(text.c_str(), &end, 16);
    if (end == nullptr || *end != '\0') {
        return fallback;
    }
    return static_cast<std::uint32_t>(parsed);
}

std::string FormatColor(std::uint32_t argb) {
    char buffer[16];
    std::snprintf(buffer, sizeof(buffer), "#%08X", static_cast<unsigned int>(argb));
    return buffer;
}

void HsvToRgb(float hue, float saturation, float value, float &r, float &g, float &b) {
    const float h = std::fmod(hue, 1.0f) * 6.0f;
    const int sector = static_cast<int>(std::floor(h));
    const float f = h - static_cast<float>(sector);
    const float p = value * (1.0f - saturation);
    const float q = value * (1.0f - saturation * f);
    const float t = value * (1.0f - saturation * (1.0f - f));
    switch (sector % 6) {
    case 0:
        r = value;
        g = t;
        b = p;
        break;
    case 1:
        r = q;
        g = value;
        b = p;
        break;
    case 2:
        r = p;
        g = value;
        b = t;
        break;
    case 3:
        r = p;
        g = q;
        b = value;
        break;
    case 4:
        r = t;
        g = p;
        b = value;
        break;
    default:
        r = value;
        g = p;
        b = q;
        break;
    }
}

void RgbToHsv(float r, float g, float b, float &hue, float &saturation, float &value) {
    const float maxChannel = std::max({r, g, b});
    const float minChannel = std::min({r, g, b});
    value = maxChannel;
    const float delta = maxChannel - minChannel;
    saturation = maxChannel <= 0.0001f ? 0.0f : delta / maxChannel;
    if (delta <= 0.0001f) {
        hue = 0.0f;
        return;
    }
    if (maxChannel == r) {
        hue = std::fmod((g - b) / delta, 6.0f);
    } else if (maxChannel == g) {
        hue = (b - r) / delta + 2.0f;
    } else {
        hue = (r - g) / delta + 4.0f;
    }
    hue /= 6.0f;
    if (hue < 0.0f) {
        hue += 1.0f;
    }
}

/** Lays chips out left to right; returns the total height used. */
float LayoutChips(Ui &ui, const Rect &area, const std::vector<std::string> &labels, float chipHeight, float gap,
                  std::vector<Rect> &out) {
    out.clear();
    float x = area.x;
    float y = area.y;
    for (const std::string &label : labels) {
        const float width = std::min(ui.MeasureText(label, 12.0f, 500) + ui.GetMetrics().Dp(24.0f), area.w);
        if (x + width > area.x + area.w && x > area.x) {
            x = area.x;
            y += chipHeight + gap;
        }
        out.push_back(Rect{x, y, width, chipHeight});
        x += width + gap;
    }
    return out.empty() ? 0.0f : (y - area.y) + chipHeight;
}

struct ConfigRow {
    enum class Kind { V1, V2, Section, CategoryChips, AdvancedToggle, Empty } kind = Kind::V1;
    const V1Config *v1 = nullptr;
    const V2Node *v2 = nullptr;
    float height = 0.0f;
    bool fullWidth = true;
    bool expandedColor = false;
    Rect bounds;
};

bool EvaluateConditions(const std::vector<V2Condition> &conditions,
                        const std::function<std::string(const std::string &)> &lookup) {
    for (const V2Condition &condition : conditions) {
        const std::string actual = lookup(condition.key);
        switch (condition.op) {
        case V2ConditionOp::Equals:
            if (actual != condition.value) {
                return false;
            }
            break;
        case V2ConditionOp::NotEquals:
            if (actual == condition.value) {
                return false;
            }
            break;
        case V2ConditionOp::Truthy:
            if (!IsTruthy(actual)) {
                return false;
            }
            break;
        case V2ConditionOp::Falsy:
            if (IsTruthy(actual)) {
                return false;
            }
            break;
        case V2ConditionOp::Contains: {
            const std::vector<std::string> items = ParseListValue(actual);
            if (std::find(items.begin(), items.end(), condition.value) == items.end()) {
                return false;
            }
            break;
        }
        }
    }
    return true;
}

} // namespace

std::string KeyCodeLabel(int keyCode) {
    if (keyCode <= 0) {
        return strings::kKeybindNone;
    }
    if (keyCode >= 29 && keyCode <= 54) {
        return std::string(1, static_cast<char>('A' + (keyCode - 29)));
    }
    if (keyCode >= 7 && keyCode <= 16) {
        return std::string(1, static_cast<char>('0' + (keyCode - 7)));
    }
    if (keyCode >= 131 && keyCode <= 142) {
        return "F" + std::to_string(keyCode - 130);
    }
    switch (keyCode) {
    case 3:
        return "主页";
    case 4:
        return "返回";
    case 24:
        return "音量+";
    case 25:
        return "音量-";
    case 55:
        return ",";
    case 56:
        return ".";
    case 61:
        return "Tab";
    case 62:
        return "空格";
    case 66:
        return "回车";
    case 67:
        return "退格";
    case 68:
        return "`";
    case 69:
        return "-";
    case 70:
        return "=";
    case 71:
        return "[";
    case 72:
        return "]";
    case 73:
        return "\\";
    case 74:
        return ";";
    case 75:
        return "'";
    case 76:
        return "/";
    case 82:
        return "菜单";
    case 111:
        return "Esc";
    case 19:
        return "↑";
    case 20:
        return "↓";
    case 21:
        return "←";
    case 22:
        return "→";
    default:
        return "键 " + std::to_string(keyCode);
    }
}

bool DrawColorPicker(ViewContext &context, const Rect &area, std::uint32_t *argb, std::uint64_t scope) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    bool changed = false;

    const Color current = Color::FromArgb(*argb);
    float hue = 0.0f;
    float saturation = 0.0f;
    float value = 0.0f;
    RgbToHsv(current.r, current.g, current.b, hue, saturation, value);
    const float alpha = current.a;

    const float gap = metrics.Dp(8.0f);
    const float barHeight = metrics.Dp(18.0f);
    const float svHeight = std::max(metrics.Dp(60.0f), area.h - barHeight * 2.0f - gap * 3.0f - metrics.Dp(30.0f));
    const Rect svRect{area.x, area.y, area.w, svHeight};
    const Rect hueRect{area.x, svRect.Bottom() + gap, area.w, barHeight};
    const Rect alphaRect{area.x, hueRect.Bottom() + gap, area.w, barHeight};
    const Rect hexRect{area.x, alphaRect.Bottom() + gap, area.w, metrics.Dp(30.0f)};

    // Saturation / value field drawn as a coarse grid of solid cells.
    const float cell = metrics.Dp(8.0f);
    const int columns = std::max(1, static_cast<int>(svRect.w / cell));
    const int rows = std::max(1, static_cast<int>(svRect.h / cell));
    const float cellW = svRect.w / static_cast<float>(columns);
    const float cellH = svRect.h / static_cast<float>(rows);
    for (int row = 0; row < rows; ++row) {
        for (int column = 0; column < columns; ++column) {
            const float s = (static_cast<float>(column) + 0.5f) / static_cast<float>(columns);
            const float v = 1.0f - (static_cast<float>(row) + 0.5f) / static_cast<float>(rows);
            float r = 0.0f;
            float g = 0.0f;
            float b = 0.0f;
            HsvToRgb(hue, s, v, r, g, b);
            ui.FillRounded(Rect{svRect.x + cellW * static_cast<float>(column), svRect.y + cellH * static_cast<float>(row),
                                cellW + 0.5f, cellH + 0.5f},
                           0.0f, Color{r, g, b, 1.0f});
        }
    }
    ui.StrokeRounded(svRect, metrics.Dp(context.theme.ElementRadius()), tokens.divider, metrics.Dp(1.0f));

    const auto marker = [&](const Rect &track, float ratio) {
        const float size = metrics.Dp(14.0f);
        const Rect knob{track.x + track.w * Clamp(ratio, 0.0f, 1.0f) - size * 0.5f, track.CenterY() - size * 0.5f, size,
                        size};
        ui.FillRounded(knob, size * 0.5f, Color{1.0f, 1.0f, 1.0f, 1.0f});
        ui.StrokeRounded(knob, size * 0.5f, Color{0.0f, 0.0f, 0.0f, 0.5f}, metrics.Dp(1.5f));
    };

    const auto dragRatio = [&](const Rect &track, bool horizontal) -> float {
        const Pointer &pointer = ui.PointerState();
        if (!ui.Claim(track, scope + (horizontal ? 1u : 2u))) {
            return -1.0f;
        }
        if (horizontal) {
            return Clamp((pointer.position.x - track.x) / std::max(1.0f, track.w), 0.0f, 1.0f);
        }
        return Clamp((pointer.position.y - track.y) / std::max(1.0f, track.h), 0.0f, 1.0f);
    };

    const float svRatioX = dragRatio(svRect, true);
    const float svRatioY = dragRatio(svRect, false);
    if (ui.Owns(scope + 1u) && ui.PointerState().down) {
        const Pointer &pointer = ui.PointerState();
        const float s = Clamp((pointer.position.x - svRect.x) / std::max(1.0f, svRect.w), 0.0f, 1.0f);
        const float v = 1.0f - Clamp((pointer.position.y - svRect.y) / std::max(1.0f, svRect.h), 0.0f, 1.0f);
        if (std::fabs(s - saturation) > 0.001f || std::fabs(v - value) > 0.001f) {
            saturation = s;
            value = v;
            changed = true;
        }
    }
    (void)svRatioX;
    (void)svRatioY;

    // Hue bar.
    const int hueCells = std::max(1, static_cast<int>(hueRect.w / metrics.Dp(6.0f)));
    const float hueCellWidth = hueRect.w / static_cast<float>(hueCells);
    for (int index = 0; index < hueCells; ++index) {
        float r = 0.0f;
        float g = 0.0f;
        float b = 0.0f;
        HsvToRgb((static_cast<float>(index) + 0.5f) / static_cast<float>(hueCells), 1.0f, 1.0f, r, g, b);
        ui.FillRounded(Rect{hueRect.x + hueCellWidth * static_cast<float>(index), hueRect.y, hueCellWidth + 0.5f, hueRect.h},
                       0.0f, Color{r, g, b, 1.0f});
    }
    const float hueRatio = dragRatio(hueRect, true);
    if (hueRatio >= 0.0f && std::fabs(hueRatio - hue) > 0.001f) {
        hue = hueRatio;
        changed = true;
    }
    marker(hueRect, hue);

    // Alpha bar over the current colour.
    const int alphaCells = std::max(1, static_cast<int>(alphaRect.w / metrics.Dp(6.0f)));
    const float alphaCellWidth = alphaRect.w / static_cast<float>(alphaCells);
    for (int index = 0; index < alphaCells; ++index) {
        const float a = (static_cast<float>(index) + 0.5f) / static_cast<float>(alphaCells);
        float r = 0.0f;
        float g = 0.0f;
        float b = 0.0f;
        HsvToRgb(hue, saturation, value, r, g, b);
        ui.FillRounded(Rect{alphaRect.x + alphaCellWidth * static_cast<float>(index), alphaRect.y, alphaCellWidth + 0.5f,
                            alphaRect.h},
                       0.0f, Color{r, g, b, a});
    }
    const float alphaRatio = dragRatio(alphaRect, true);
    if (alphaRatio >= 0.0f && std::fabs(alphaRatio - alpha) > 0.001f) {
        changed = true;
        float r = 0.0f;
        float g = 0.0f;
        float b = 0.0f;
        HsvToRgb(hue, saturation, value, r, g, b);
        *argb = Color{r, g, b, alphaRatio}.ToArgb();
    }
    marker(alphaRect, alpha);

    // Hex field.
    static std::string hexText;
    std::string text = FormatColor(*argb);
    hexText = text;
    if (ui.TextField(hexRect, scope + 3u, &hexText, strings::kHex, false, tokens)) {
        const std::uint32_t parsed = ParseColor(hexText, *argb);
        if (parsed != *argb) {
            *argb = parsed;
            changed = true;
        }
    }

    if (changed && alphaRatio < 0.0f) {
        float r = 0.0f;
        float g = 0.0f;
        float b = 0.0f;
        HsvToRgb(hue, saturation, value, r, g, b);
        *argb = Color{r, g, b, alpha}.ToArgb();
    }
    return changed;
}

namespace {

void DrawV1Row(ViewContext &context, ModulesViewState &state, const ModuleEntry &module, const V1Config &config,
               const Rect &row, bool expandedColor) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    const RowLayout layout = LayoutRow(row, metrics);
    const std::uint64_t scope = ui.Id(config.key.c_str());
    const std::string value = context.registry.ValueOf(module, config.key);

    const bool wrappedRadio = config.type == pl::modmenu::ConfigType::Radio && row.h > metrics.Dp(kRowHeightDp);
    const Rect label = wrappedRadio ? Rect{row.x, row.y, row.w, metrics.Dp(24.0f)} : layout.label;
    ui.DrawTextInBox(config.displayName.empty() ? config.key : config.displayName, label, 12.5f, tokens.onSurface, 500);

    switch (config.type) {
    case pl::modmenu::ConfigType::Toggle: {
        bool enabled = IsTruthy(value);
        const Rect toggleRect{layout.control.Right() - metrics.Dp(42.0f), layout.control.CenterY() - metrics.Dp(12.0f),
                              metrics.Dp(42.0f), metrics.Dp(24.0f)};
        if (ui.Toggle(toggleRect, scope, &enabled, tokens)) {
            context.registry.SetConfig(module.id, config.key, enabled ? "true" : "false");
        }
        break;
    }
    case pl::modmenu::ConfigType::SliderInt: {
        float min = 0.0f;
        float max = 100.0f;
        ParseFloat(config.minValue, min);
        ParseFloat(config.maxValue, max);
        float current = min;
        ParseFloat(value, current);
        float next = current;
        const Rect sliderRect{layout.control.x, layout.control.CenterY() - metrics.Dp(18.0f), layout.control.w - metrics.Dp(46.0f),
                              metrics.Dp(36.0f)};
        if (ui.Slider(sliderRect, scope, current, min, max, 1.0f, &next, tokens)) {
            context.registry.SetConfig(module.id, config.key, std::to_string(static_cast<int>(std::lround(next))));
        }
        ui.DrawTextInBox(std::to_string(static_cast<int>(std::lround(next))), Rect{sliderRect.Right(), layout.control.y,
                                                                                metrics.Dp(44.0f), layout.control.h},
                         12.0f, tokens.onSurfaceVariant, 500, TextAlign::Right);
        break;
    }
    case pl::modmenu::ConfigType::SliderFloat: {
        float min = 0.0f;
        float max = 1.0f;
        ParseFloat(config.minValue, min);
        ParseFloat(config.maxValue, max);
        float current = min;
        ParseFloat(value, current);
        float next = current;
        const Rect sliderRect{layout.control.x, layout.control.CenterY() - metrics.Dp(18.0f), layout.control.w - metrics.Dp(46.0f),
                              metrics.Dp(36.0f)};
        if (ui.Slider(sliderRect, scope, current, min, max, (max - min) / 200.0f, &next, tokens)) {
            context.registry.SetConfig(module.id, config.key, FormatFloatFull(next));
        }
        ui.DrawTextInBox(FormatFloat(next), Rect{sliderRect.Right(), layout.control.y, metrics.Dp(44.0f), layout.control.h},
                         12.0f, tokens.onSurfaceVariant, 500, TextAlign::Right);
        break;
    }
    case pl::modmenu::ConfigType::Radio: {
        const std::vector<std::string> options = SplitString(config.minValue, ',');
        if (options.empty()) break;
        int selected = 0;
        ParseInt(value, selected);
        selected = ClampInt(selected, 0, static_cast<int>(options.size()) - 1);
        if (options.size() <= 3) {
            int next = selected;
            if (ui.Segmented(layout.control, scope, options, selected, &next, tokens)) {
                context.registry.SetConfig(module.id, config.key, std::to_string(next));
            }
        } else {
            std::vector<Rect> chips;
            const Rect choices{row.x, row.y + metrics.Dp(24.0f), row.w, row.h - metrics.Dp(24.0f)};
            LayoutChips(ui, choices, options, metrics.Dp(26.0f), metrics.Dp(4.0f), chips);
            for (std::size_t index = 0; index < chips.size(); ++index) {
                if (ui.Chip(chips[index], scope + index + 1, options[index], selected == static_cast<int>(index), tokens,
                            11.0f)) {
                    context.registry.SetConfig(module.id, config.key, std::to_string(index));
                }
            }
        }
        break;
    }
    case pl::modmenu::ConfigType::Color: {
        const std::uint32_t color = ParseColor(value, 0xFFFFFFFFu);
        const Rect swatch{layout.control.Right() - metrics.Dp(36.0f), layout.control.CenterY() - metrics.Dp(13.0f),
                          metrics.Dp(36.0f), metrics.Dp(26.0f)};
        if (ui.Swatch(swatch, scope, color, state.openColorKey == config.key, tokens)) {
            state.openColorKey = state.openColorKey == config.key ? std::string() : config.key;
        }
        ui.DrawTextInBox(FormatColor(color), Rect{layout.control.x, layout.control.y, layout.control.w - metrics.Dp(44.0f),
                                                  layout.control.h},
                         11.5f, tokens.onSurfaceVariant, 400, TextAlign::Right);
        if (expandedColor && state.openColorKey == config.key) {
            std::uint32_t edited = color;
            const Rect picker{layout.row.x, layout.row.Bottom() + metrics.Dp(4.0f), layout.row.w, metrics.Dp(180.0f)};
            if (DrawColorPicker(context, picker, &edited, scope + 100u)) {
                context.registry.SetConfig(module.id, config.key, FormatColor(edited));
            }
        }
        break;
    }
    case pl::modmenu::ConfigType::Keybind: {
        int keyCode = 0;
        ParseInt(value, keyCode);
        const bool capturing = state.captureKey == config.key;
        if (ui.KeybindButton(layout.control, scope, capturing ? strings::kKeybindCapture : KeyCodeLabel(keyCode), capturing,
                             tokens)) {
            state.captureKey = capturing ? std::string() : config.key;
            ui.SetKeyCapture(!capturing);
        }
        if (capturing) {
            for (const KeyEvent &key : ui.Keys()) {
                if (!key.down) {
                    continue;
                }
                const int captured = key.keyCode == 4 ? 0 : key.keyCode;
                context.registry.SetConfig(module.id, config.key, std::to_string(captured));
                state.captureKey.clear();
                ui.SetKeyCapture(false);
                break;
            }
        }
        break;
    }
    case pl::modmenu::ConfigType::Text: {
        std::string text = value;
        if (ui.TextField(layout.control, scope, &text, config.displayName, false, tokens)) {
            context.registry.SetConfig(module.id, config.key, text);
        }
        break;
    }
    case pl::modmenu::ConfigType::Button: {
        if (ui.Button(layout.control, scope, config.displayName, Icon::Count, tokens.accent, tokens.onAccent,
                      metrics.Dp(context.theme.ElementRadius()), 12.0f)) {
            context.registry.SetConfig(module.id, config.key, "true");
        }
        break;
    }
    default:
        break;
    }
}

void DrawV2Row(ViewContext &context, ModulesViewState &state, const ModuleEntry &module, const V2Node &node,
               const Rect &row, bool expandedColor) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    const std::uint64_t scope = ui.Id(node.id.empty() ? node.key.c_str() : node.id.c_str());
    const auto lookup = [&](const std::string &key) { return context.registry.ValueOf(module, key); };
    const bool enabled = !node.disabled && EvaluateConditions(node.enabledWhen, lookup);
    const std::string value = node.key.empty() ? std::string() : lookup(node.key);

    const std::string title = node.title.empty() ? node.key : node.title;
    const RowLayout layout = LayoutRow(row, metrics);
    const Color labelColor = enabled ? tokens.onSurface : tokens.onSurfaceDisabled;

    switch (node.type) {
    case V2ControlType::Info: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        if (!node.description.empty()) {
            const Rect description{row.x, row.y + row.h * 0.5f, row.w, row.h * 0.5f};
            ui.DrawTextInBox(node.description, description, 11.0f, tokens.onSurfaceVariant, 400);
        }
        break;
    }
    case V2ControlType::Section:
        break;
    case V2ControlType::Toggle: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        bool on = IsTruthy(value);
        const Rect toggleRect{layout.control.Right() - metrics.Dp(42.0f), layout.control.CenterY() - metrics.Dp(12.0f),
                              metrics.Dp(42.0f), metrics.Dp(24.0f)};
        if (enabled && ui.Toggle(toggleRect, scope, &on, tokens)) {
            context.registry.SetConfig(module.id, node.key, on ? "true" : "false");
        }
        break;
    }
    case V2ControlType::SliderInt:
    case V2ControlType::SliderFloat: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        float min = 0.0f;
        float max = 100.0f;
        ParseFloat(node.minValue, min);
        ParseFloat(node.maxValue, max);
        float step = 1.0f;
        if (!ParseFloat(node.step, step) || step <= 0.0f) {
            step = node.type == V2ControlType::SliderInt ? 1.0f : (max - min) / 200.0f;
        }
        float current = min;
        ParseFloat(value, current);
        float next = current;
        const Rect sliderRect{layout.control.x, layout.control.CenterY() - metrics.Dp(18.0f),
                              layout.control.w - metrics.Dp(52.0f), metrics.Dp(36.0f)};
        if (enabled && ui.Slider(sliderRect, scope, current, min, max, step, &next, tokens)) {
            const std::string written = node.type == V2ControlType::SliderInt
                                            ? std::to_string(static_cast<int>(std::lround(next)))
                                            : FormatFloatFull(next);
            context.registry.SetConfig(module.id, node.key, written);
        }
        std::string label = node.type == V2ControlType::SliderInt ? std::to_string(static_cast<int>(std::lround(next)))
                                                                  : FormatFloat(next);
        if (!node.unit.empty()) {
            label += node.unit;
        }
        ui.DrawTextInBox(label, Rect{sliderRect.Right(), layout.control.y, metrics.Dp(50.0f), layout.control.h}, 11.5f,
                         tokens.onSurfaceVariant, 500, TextAlign::Right);
        break;
    }
    case V2ControlType::RangeSlider: {
        ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
        const std::vector<std::string> parts = ParseListValue(value);
        float low = 0.0f;
        float high = 100.0f;
        ParseFloat(node.minValue, low);
        ParseFloat(node.maxValue, high);
        float first = low;
        float second = high;
        if (parts.size() >= 2) {
            ParseFloat(parts[0], first);
            ParseFloat(parts[1], second);
        }
        float step = 1.0f;
        if (!ParseFloat(node.step, step) || step <= 0.0f) {
            step = (high - low) / 100.0f;
        }
        const Rect sliderArea{row.x, row.y + metrics.Dp(24.0f), row.w - metrics.Dp(72.0f), metrics.Dp(30.0f)};
        float nextFirst = first;
        float nextSecond = second;
        bool changed = false;
        if (enabled && ui.Slider(sliderArea, scope, first, low, high, step, &nextFirst, tokens)) {
            nextFirst = std::min(nextFirst, second);
            changed = true;
        }
        const Rect secondArea{row.x, sliderArea.Bottom() + metrics.Dp(2.0f), sliderArea.w, metrics.Dp(30.0f)};
        if (enabled && ui.Slider(secondArea, scope + 1u, second, low, high, step, &nextSecond, tokens)) {
            nextSecond = std::max(nextSecond, nextFirst);
            changed = true;
        }
        if (changed) {
            JsonWriter writer;
            writer.BeginArray();
            writer.Number(nextFirst);
            writer.Number(nextSecond);
            writer.EndArray();
            context.registry.SetConfig(module.id, node.key, writer.Take());
        }
        ui.DrawTextInBox(FormatFloat(nextFirst) + " – " + FormatFloat(nextSecond),
                         Rect{sliderArea.Right(), row.y + metrics.Dp(24.0f), metrics.Dp(70.0f), metrics.Dp(60.0f)}, 11.5f,
                         tokens.onSurfaceVariant, 500, TextAlign::Right);
        break;
    }
    case V2ControlType::Choice: {
        std::vector<std::string> labels;
        std::vector<std::string> values;
        for (const V2Option &option : node.options) {
            labels.push_back(option.label.empty() ? option.value : option.label);
            values.push_back(option.value);
        }
        int selected = 0;
        for (std::size_t index = 0; index < values.size(); ++index) {
            if (values[index] == value) {
                selected = static_cast<int>(index);
                break;
            }
        }
        const bool segmented = node.style == V2ChoiceStyle::Segmented ||
                               (node.style == V2ChoiceStyle::Auto && labels.size() <= 4 && labels.size() > 0);
        if (segmented && labels.size() <= 4) {
            ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
            int next = selected;
            if (enabled && ui.Segmented(layout.control, scope, labels, selected, &next, tokens)) {
                context.registry.SetConfig(module.id, node.key, values[static_cast<std::size_t>(next)]);
            }
        } else {
            ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
            std::vector<Rect> chips;
            LayoutChips(ui, Rect{row.x, row.y + metrics.Dp(24.0f), row.w, row.h - metrics.Dp(24.0f)}, labels,
                        metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
            for (std::size_t index = 0; index < chips.size(); ++index) {
                const V2Option &option = node.options[index];
                if (enabled && !option.disabled &&
                    ui.Chip(chips[index], scope + index + 1, labels[index], selected == static_cast<int>(index), tokens)) {
                    context.registry.SetConfig(module.id, node.key, values[index]);
                }
            }
        }
        break;
    }
    case V2ControlType::MultiChoice: {
        ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
        std::vector<std::string> labels;
        for (const V2Option &option : node.options) {
            labels.push_back(option.label.empty() ? option.value : option.label);
        }
        const std::vector<std::string> selected = ParseListValue(value);
        std::vector<Rect> chips;
        LayoutChips(ui, Rect{row.x, row.y + metrics.Dp(24.0f), row.w, row.h - metrics.Dp(24.0f)}, labels,
                    metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
        for (std::size_t index = 0; index < chips.size(); ++index) {
            const V2Option &option = node.options[index];
            const bool active = std::find(selected.begin(), selected.end(), option.value) != selected.end();
            if (enabled && !option.disabled && ui.Chip(chips[index], scope + index + 1, labels[index], active, tokens)) {
                std::vector<std::string> updated = selected;
                const auto position = std::find(updated.begin(), updated.end(), option.value);
                if (position != updated.end()) {
                    updated.erase(position);
                } else {
                    updated.push_back(option.value);
                }
                JsonWriter writer;
                writer.BeginArray();
                for (const std::string &item : updated) {
                    writer.String(item);
                }
                writer.EndArray();
                context.registry.SetConfig(module.id, node.key, writer.Take());
            }
        }
        break;
    }
    case V2ControlType::ToggleGroup: {
        ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
        std::vector<std::string> labels;
        for (const V2Option &option : node.options) {
            labels.push_back(option.label.empty() ? option.value : option.label);
        }
        std::vector<Rect> chips;
        LayoutChips(ui, Rect{row.x, row.y + metrics.Dp(24.0f), row.w, row.h - metrics.Dp(24.0f)}, labels,
                    metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
        for (std::size_t index = 0; index < chips.size(); ++index) {
            const V2Option &option = node.options[index];
            const std::string key = option.key.empty() ? option.value : option.key;
            bool active = IsTruthy(lookup(key));
            if (enabled && !option.disabled && ui.Chip(chips[index], scope + index + 1, labels[index], active, tokens)) {
                context.registry.SetConfig(module.id, key, active ? "false" : "true");
            }
        }
        break;
    }
    case V2ControlType::OrderedList: {
        ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
        std::vector<std::string> order = ParseListValue(value);
        float y = row.y + metrics.Dp(24.0f);
        const float itemHeight = metrics.Dp(32.0f);
        for (std::size_t index = 0; index < order.size(); ++index) {
            const Rect item{row.x, y, row.w, itemHeight};
            ui.FillRounded(item, metrics.Dp(context.theme.ElementRadius()), tokens.surface);
            ui.DrawTextInBox(std::to_string(index + 1) + ". " + order[index],
                             Rect{item.x + metrics.Dp(10.0f), item.y, item.w - metrics.Dp(76.0f), item.h}, 12.0f,
                             tokens.onSurface, 400);
            const Rect upRect{item.Right() - metrics.Dp(68.0f), item.y + metrics.Dp(4.0f), metrics.Dp(28.0f),
                              metrics.Dp(24.0f)};
            const Rect downRect{item.Right() - metrics.Dp(36.0f), item.y + metrics.Dp(4.0f), metrics.Dp(28.0f),
                                metrics.Dp(24.0f)};
            if (enabled && node.allowReorder && index > 0 &&
                ui.IconButton(upRect, scope + 100u + index * 2u, Icon::ArrowUp, tokens.onSurfaceVariant,
                              metrics.Dp(context.theme.ElementRadius()), Color{}, true)) {
                std::swap(order[index], order[index - 1]);
                JsonWriter writer;
                writer.BeginArray();
                for (const std::string &entry : order) {
                    writer.String(entry);
                }
                writer.EndArray();
                context.registry.SetConfig(module.id, node.key, writer.Take());
            }
            if (enabled && node.allowReorder && index + 1 < order.size() &&
                ui.IconButton(downRect, scope + 101u + index * 2u, Icon::ArrowDown, tokens.onSurfaceVariant,
                              metrics.Dp(context.theme.ElementRadius()), Color{}, true)) {
                std::swap(order[index], order[index + 1]);
                JsonWriter writer;
                writer.BeginArray();
                for (const std::string &entry : order) {
                    writer.String(entry);
                }
                writer.EndArray();
                context.registry.SetConfig(module.id, node.key, writer.Take());
            }
            y += itemHeight + metrics.Dp(4.0f);
        }
        std::vector<std::string> remaining;
        std::vector<std::string> remainingValues;
        for (const V2Option &option : node.options) {
            if (std::find(order.begin(), order.end(), option.value) == order.end() && !option.disabled) {
                remaining.push_back(option.label.empty() ? option.value : option.label);
                remainingValues.push_back(option.value);
            }
        }
        if (!remaining.empty()) {
            std::vector<Rect> chips;
            LayoutChips(ui, Rect{row.x, y, row.w, row.Bottom() - y}, remaining, metrics.Dp(28.0f), metrics.Dp(6.0f),
                        chips);
            for (std::size_t index = 0; index < chips.size(); ++index) {
                if (enabled && ui.Chip(chips[index], scope + 500u + index, remaining[index], false, tokens)) {
                    std::vector<std::string> updated = order;
                    updated.push_back(remainingValues[index]);
                    JsonWriter writer;
                    writer.BeginArray();
                    for (const std::string &entry : updated) {
                        writer.String(entry);
                    }
                    writer.EndArray();
                    context.registry.SetConfig(module.id, node.key, writer.Take());
                }
            }
        }
        break;
    }
    case V2ControlType::Color: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        const std::uint32_t color = ParseColor(value, 0xFFFFFFFFu);
        const Rect swatch{layout.control.Right() - metrics.Dp(36.0f), layout.control.CenterY() - metrics.Dp(13.0f),
                          metrics.Dp(36.0f), metrics.Dp(26.0f)};
        if (enabled && ui.Swatch(swatch, scope, color, state.openColorKey == node.key, tokens)) {
            state.openColorKey = state.openColorKey == node.key ? std::string() : node.key;
        }
        ui.DrawTextInBox(FormatColor(color), Rect{layout.control.x, layout.control.y, layout.control.w - metrics.Dp(44.0f),
                                                  layout.control.h},
                         11.5f, tokens.onSurfaceVariant, 400, TextAlign::Right);
        if (expandedColor && state.openColorKey == node.key) {
            std::uint32_t edited = color;
            const Rect picker{layout.row.x, layout.row.Bottom() + metrics.Dp(4.0f), layout.row.w, metrics.Dp(180.0f)};
            if (DrawColorPicker(context, picker, &edited, scope + 100u)) {
                std::string written = FormatColor(edited);
                if (!node.colorAlpha) {
                    written[1] = 'F';
                    written[2] = 'F';
                }
                context.registry.SetConfig(module.id, node.key, written);
            }
        }
        break;
    }
    case V2ControlType::Keybind: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        int keyCode = 0;
        ParseInt(value, keyCode);
        const bool capturing = state.captureKey == node.key;
        if (enabled && ui.KeybindButton(layout.control, scope, capturing ? strings::kKeybindCapture : KeyCodeLabel(keyCode),
                                        capturing, tokens)) {
            state.captureKey = capturing ? std::string() : node.key;
            ui.SetKeyCapture(!capturing);
        }
        if (capturing) {
            for (const KeyEvent &key : ui.Keys()) {
                if (!key.down) {
                    continue;
                }
                const int captured = key.keyCode == 4 ? 0 : key.keyCode;
                context.registry.SetConfig(module.id, node.key, std::to_string(captured));
                state.captureKey.clear();
                ui.SetKeyCapture(false);
                break;
            }
        }
        break;
    }
    case V2ControlType::Text: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        std::string text = value;
        if (enabled && ui.TextField(layout.control, scope, &text, node.placeholder, false, tokens)) {
            if (node.maxLength > 0 && text.size() > static_cast<std::size_t>(node.maxLength)) {
                text.resize(static_cast<std::size_t>(node.maxLength));
            }
            context.registry.SetConfig(module.id, node.key, text);
        }
        break;
    }
    case V2ControlType::MultilineText: {
        ui.DrawTextInBox(title, Rect{row.x, row.y, row.w, metrics.Dp(22.0f)}, 12.5f, labelColor, 500);
        std::string text = value;
        const Rect field{row.x, row.y + metrics.Dp(24.0f), row.w, row.h - metrics.Dp(24.0f)};
        if (enabled && ui.TextField(field, scope, &text, node.placeholder, true, tokens)) {
            if (node.maxLength > 0 && text.size() > static_cast<std::size_t>(node.maxLength)) {
                text.resize(static_cast<std::size_t>(node.maxLength));
            }
            context.registry.SetConfig(module.id, node.key, text);
        }
        break;
    }
    case V2ControlType::Button: {
        ui.DrawTextInBox(title, layout.label, 12.5f, labelColor, 500);
        if (enabled && ui.Button(layout.control, scope, title, Icon::Count, tokens.accent, tokens.onAccent,
                                 metrics.Dp(context.theme.ElementRadius()), 12.0f)) {
            context.registry.SetConfig(module.id, node.key, node.actionValue);
        }
        break;
    }
    default:
        break;
    }
}

float MeasureV2Row(Ui &ui, const V2Node &node, float rowWidth, const std::string &value) {
    const Metrics &metrics = ui.GetMetrics();
    switch (node.type) {
    case V2ControlType::RangeSlider:
        return metrics.Dp(88.0f);
    case V2ControlType::MultilineText:
        return metrics.Dp(104.0f);
    case V2ControlType::MultiChoice:
    case V2ControlType::ToggleGroup: {
        std::vector<std::string> labels;
        for (const V2Option &option : node.options) {
            labels.push_back(option.label.empty() ? option.value : option.label);
        }
        std::vector<Rect> chips;
        const float height = LayoutChips(ui, Rect{0.0f, 0.0f, rowWidth, 10000.0f}, labels, metrics.Dp(28.0f),
                                         metrics.Dp(6.0f), chips);
        return metrics.Dp(24.0f) + height + metrics.Dp(4.0f);
    }
    case V2ControlType::Choice: {
        const bool segmented = node.style == V2ChoiceStyle::Segmented ||
                               (node.style == V2ChoiceStyle::Auto && node.options.size() <= 4 && !node.options.empty());
        if (segmented && node.options.size() <= 4) {
            return metrics.Dp(kRowHeightDp);
        }
        std::vector<std::string> labels;
        for (const V2Option &option : node.options) {
            labels.push_back(option.label.empty() ? option.value : option.label);
        }
        std::vector<Rect> chips;
        const float height = LayoutChips(ui, Rect{0.0f, 0.0f, rowWidth, 10000.0f}, labels, metrics.Dp(28.0f),
                                         metrics.Dp(6.0f), chips);
        return metrics.Dp(24.0f) + height + metrics.Dp(4.0f);
    }
    case V2ControlType::OrderedList: {
        const auto order = ParseListValue(value);
        std::vector<std::string> labels;
        for (const auto &option : node.options) {
            if (!option.disabled && std::find(order.begin(), order.end(), option.value) == order.end())
                labels.push_back(option.label.empty() ? option.value : option.label);
        }
        std::vector<Rect> chips;
        return metrics.Dp(24.0f + 36.0f * static_cast<float>(order.size())) +
               LayoutChips(ui, Rect{0.0f, 0.0f, rowWidth, 0.0f}, labels, metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
    }
    case V2ControlType::Section:
        return metrics.Dp(kSectionHeightDp);
    default:
        return metrics.Dp(kRowHeightDp);
    }
}

} // namespace

void DrawConfigView(ViewContext &context, ModulesViewState &state, const Rect &content) {
    Ui &ui = context.ui;
    const Metrics &metrics = ui.GetMetrics();
    const Tokens &tokens = context.theme.Content();
    const ModuleEntry *module = context.registry.FindModule(state.configModuleId);
    if (module == nullptr) {
        state.configModuleId.clear();
        return;
    }

    const Rect viewport = content;
    const Rect body = ui.ScrollContent(viewport);
    if (body.Empty()) return;

    ui.PushScope("config");
    ui.PushScope(module->id);
    const float gap = metrics.Dp(8.0f);
    ConfigGrid grid{body, gap, metrics.Dp(4.0f), body.w >= metrics.Dp(520.0f)};

    // ---- rows
    std::vector<ConfigRow> rows;
    const auto lookup = [&](const std::string &key) { return context.registry.ValueOf(*module, key); };

    if (module->hasSchema && !module->schema.nodes.empty()) {
        std::vector<std::string> categories;
        for (const V2Category &category : module->schema.categories) {
            categories.push_back(category.title.empty() ? category.id : category.title);
        }
        if (categories.size() > 1) {
            ConfigRow row;
            row.kind = ConfigRow::Kind::CategoryChips;
            std::vector<Rect> chips;
            row.height = LayoutChips(ui, body, categories, metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
            rows.push_back(row);
        }

        bool hasAdvanced = false;
        for (const V2Node &node : module->schema.nodes) {
            if (node.advanced) {
                hasAdvanced = true;
                break;
            }
        }
        if (hasAdvanced) {
            ConfigRow row;
            row.kind = ConfigRow::Kind::AdvancedToggle;
            row.height = metrics.Dp(40.0f);
            rows.push_back(row);
        }

        const std::string activeCategory = state.configCategory.empty()
                                               ? (module->schema.defaultCategory.empty()
                                                      ? (module->schema.categories.empty()
                                                             ? std::string()
                                                             : module->schema.categories.front().id)
                                                      : module->schema.defaultCategory)
                                               : state.configCategory;

        for (const V2Node &node : module->schema.nodes) {
            if (node.advanced && !state.configShowAdvanced) {
                continue;
            }
            if (!node.category.empty() && !activeCategory.empty() && node.category != activeCategory) {
                continue;
            }
            if (!node.section.empty() &&
                std::find(state.collapsedSections.begin(), state.collapsedSections.end(), node.section) !=
                    state.collapsedSections.end()) {
                continue;
            }
            if (!EvaluateConditions(node.visibleWhen, lookup)) {
                continue;
            }
            ConfigRow row;
            row.kind = node.type == V2ControlType::Section ? ConfigRow::Kind::Section : ConfigRow::Kind::V2;
            row.v2 = &node;
            row.expandedColor = node.type == V2ControlType::Color && state.openColorKey == node.key;
            switch (node.type) {
            case V2ControlType::Toggle:
            case V2ControlType::SliderInt:
            case V2ControlType::SliderFloat:
            case V2ControlType::Text:
            case V2ControlType::Keybind:
            case V2ControlType::Button:
            case V2ControlType::Color:
                row.fullWidth = row.expandedColor;
                break;
            default:
                break;
            }
            row.height = MeasureV2Row(ui, node, row.fullWidth ? body.w : grid.ColumnWidth(),
                                      node.type == V2ControlType::OrderedList ? lookup(node.key) : std::string());
            rows.push_back(row);
        }
    } else {
        for (const V1Config &config : module->configs) {
            if (!config.dependsOn.empty() && !IsTruthy(lookup(config.dependsOn))) {
                continue;
            }
            ConfigRow row;
            row.kind = ConfigRow::Kind::V1;
            row.v1 = &config;
            using ConfigType = pl::modmenu::ConfigType;
            row.expandedColor = config.type == ConfigType::Color && state.openColorKey == config.key;
            row.fullWidth = config.type == ConfigType::Radio || row.expandedColor;
            row.height = metrics.Dp(kRowHeightDp);
            if (config.type == ConfigType::Radio) {
                const auto options = SplitString(config.minValue, ',');
                if (options.size() > 3) {
                    std::vector<Rect> chips;
                    row.height = metrics.Dp(24.0f) +
                                 LayoutChips(ui, body, options, metrics.Dp(26.0f), metrics.Dp(4.0f), chips);
                }
            }
            rows.push_back(row);
        }
    }

    if (rows.empty()) {
        ConfigRow row;
        row.kind = ConfigRow::Kind::Empty;
        row.height = metrics.Dp(kRowHeightDp);
        rows.push_back(row);
    }

    for (auto &row : rows) {
        row.bounds = grid.Place(row.height, row.expandedColor ? metrics.Dp(184.0f) : 0.0f, row.fullWidth);
    }
    const float contentHeight = grid.Height();
    float offset = 0.0f;
    ui.ScrollArea(viewport, ui.Id("scroll"), contentHeight, &offset);
    ui.PushContentClip(body);

    for (const ConfigRow &row : rows) {
        Rect rect = row.bounds;
        rect.y += body.y - offset;
        if (rect.Bottom() + (row.expandedColor ? metrics.Dp(184.0f) : 0.0f) >= body.y && rect.y <= body.Bottom()) {
            switch (row.kind) {
            case ConfigRow::Kind::V1:
                DrawV1Row(context, state, *module, *row.v1, rect, row.expandedColor);
                break;
            case ConfigRow::Kind::V2:
                DrawV2Row(context, state, *module, *row.v2, rect, row.expandedColor);
                break;
            case ConfigRow::Kind::Section: {
                const bool collapsed = std::find(state.collapsedSections.begin(), state.collapsedSections.end(),
                                                 row.v2->id) != state.collapsedSections.end();
                ui.FillRounded(rect, metrics.Dp(context.theme.ElementRadius()), tokens.surface);
                if (row.v2->collapsible) {
                    ui.DrawIcon(collapsed ? Icon::ChevronRight : Icon::ChevronDown,
                                Rect{rect.x + metrics.Dp(8.0f), rect.CenterY() - metrics.Dp(8.0f), metrics.Dp(16.0f),
                                     metrics.Dp(16.0f)},
                                tokens.onSurfaceVariant);
                }
                ui.DrawTextInBox(row.v2->title, Rect{rect.x + metrics.Dp(30.0f), rect.y, rect.w - metrics.Dp(36.0f), rect.h},
                                 12.5f, tokens.onSurface, 700);
                if (row.v2->collapsible && ui.Clicked(rect, ui.Id(row.v2->id.c_str()))) {
                    const auto position = std::find(state.collapsedSections.begin(), state.collapsedSections.end(),
                                                     row.v2->id);
                    if (position != state.collapsedSections.end()) {
                        state.collapsedSections.erase(position);
                    } else {
                        state.collapsedSections.push_back(row.v2->id);
                    }
                }
                break;
            }
            case ConfigRow::Kind::CategoryChips: {
                std::vector<std::string> labels;
                for (const V2Category &category : module->schema.categories) {
                    labels.push_back(category.title.empty() ? category.id : category.title);
                }
                std::vector<Rect> chips;
                LayoutChips(ui, rect, labels, metrics.Dp(28.0f), metrics.Dp(6.0f), chips);
                const std::string activeCategory =
                    state.configCategory.empty() ? module->schema.defaultCategory : state.configCategory;
                for (std::size_t index = 0; index < chips.size() && index < module->schema.categories.size(); ++index) {
                    if (ui.Chip(chips[index], ui.Id("category") + index, labels[index],
                                module->schema.categories[index].id == activeCategory, tokens)) {
                        state.configCategory = module->schema.categories[index].id;
                    }
                }
                break;
            }
            case ConfigRow::Kind::AdvancedToggle: {
                const RowLayout layout = LayoutRow(rect, metrics);
                ui.DrawTextInBox(strings::kAdvanced, layout.label, 12.5f, tokens.onSurface, 500);
                bool advanced = state.configShowAdvanced;
                const Rect toggleRect{layout.control.Right() - metrics.Dp(42.0f), layout.control.CenterY() - metrics.Dp(12.0f),
                                      metrics.Dp(42.0f), metrics.Dp(24.0f)};
                if (ui.Toggle(toggleRect, ui.Id("advanced"), &advanced, tokens)) {
                    state.configShowAdvanced = advanced;
                }
                break;
            }
            case ConfigRow::Kind::Empty:
                ui.DrawTextInBox(strings::kNoConfig, rect, 12.5f, tokens.onSurfaceVariant, 400, TextAlign::Center);
                break;
            }
        }
    }

    ui.PopContentClip();
    ui.DrawScrollbar(viewport, offset, contentHeight, tokens);
    ui.PopScope();
    ui.PopScope();
}

} // namespace copper::panel
