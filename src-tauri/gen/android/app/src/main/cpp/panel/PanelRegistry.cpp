// Mirror of the upstream Mod Menu registry: implementation.

#include "PanelRegistry.h"

#include <algorithm>
#include <cstring>
#include <unordered_map>

#include "PanelJson.h"
#include "PanelLog.h"
#include "pl/runtime/ModMenuBridge.h"

namespace copper::panel {

namespace {

V2ControlType ParseControlType(const std::string &value) {
    if (value == "toggle") return V2ControlType::Toggle;
    if (value == "slider_int") return V2ControlType::SliderInt;
    if (value == "slider_float") return V2ControlType::SliderFloat;
    if (value == "range_slider") return V2ControlType::RangeSlider;
    if (value == "choice") return V2ControlType::Choice;
    if (value == "multi_choice") return V2ControlType::MultiChoice;
    if (value == "toggle_group") return V2ControlType::ToggleGroup;
    if (value == "ordered_list") return V2ControlType::OrderedList;
    if (value == "color") return V2ControlType::Color;
    if (value == "keybind") return V2ControlType::Keybind;
    if (value == "text") return V2ControlType::Text;
    if (value == "multiline_text") return V2ControlType::MultilineText;
    if (value == "button") return V2ControlType::Button;
    if (value == "section") return V2ControlType::Section;
    return V2ControlType::Info;
}

V2ChoiceStyle ParseChoiceStyle(const std::string &value) {
    if (value == "radio") return V2ChoiceStyle::Radio;
    if (value == "segmented") return V2ChoiceStyle::Segmented;
    if (value == "dropdown") return V2ChoiceStyle::Dropdown;
    if (value == "chips") return V2ChoiceStyle::Chips;
    if (value == "checklist") return V2ChoiceStyle::Checklist;
    return V2ChoiceStyle::Auto;
}

V2ConditionOp ParseConditionOp(const std::string &value) {
    if (value == "not_equals") return V2ConditionOp::NotEquals;
    if (value == "truthy") return V2ConditionOp::Truthy;
    if (value == "falsy") return V2ConditionOp::Falsy;
    if (value == "contains") return V2ConditionOp::Contains;
    return V2ConditionOp::Equals;
}

std::vector<V2Condition> ParseConditions(const JsonValue &value) {
    std::vector<V2Condition> result;
    if (!value.IsArray()) {
        return result;
    }
    for (const JsonValue &item : value.Items()) {
        V2Condition condition;
        condition.key = item.GetString("key");
        condition.op = ParseConditionOp(item.GetString("op", "equals"));
        condition.value = item.GetString("value");
        if (!condition.key.empty()) {
            result.push_back(std::move(condition));
        }
    }
    return result;
}

} // namespace

bool ParseV2Schema(const std::string &json, V2Schema &out) {
    JsonValue root;
    std::string error;
    if (!JsonValue::Parse(json, root, &error)) {
        log::Warn("V2 schema parse failed: %s", error.c_str());
        return false;
    }
    if (!root.IsObject()) {
        return false;
    }
    V2Schema schema;
    schema.version = static_cast<int>(root.GetNumber("version", 2.0));
    schema.defaultCategory = root.GetString("default_category");

    if (const JsonValue *categories = root.Find("categories"); categories != nullptr && categories->IsArray()) {
        for (const JsonValue &item : categories->Items()) {
            V2Category category;
            category.id = item.GetString("id");
            category.title = item.GetString("title");
            category.description = item.GetString("description");
            schema.categories.push_back(std::move(category));
        }
    }

    if (const JsonValue *nodes = root.Find("nodes"); nodes != nullptr && nodes->IsArray()) {
        for (const JsonValue &item : nodes->Items()) {
            V2Node node;
            node.id = item.GetString("id");
            node.key = item.GetString("key");
            node.category = item.GetString("category");
            node.title = item.GetString("title");
            node.description = item.GetString("description");
            node.section = item.GetString("section");
            node.type = ParseControlType(item.GetString("type", "info"));
            node.style = ParseChoiceStyle(item.GetString("style", "auto"));
            node.defaultValue = item.GetString("default_value");
            if (const JsonValue *current = item.Find("current_value"); current != nullptr && current->IsString()) {
                node.currentValue = current->String();
                node.hasCurrentValue = true;
            }
            node.minValue = item.GetString("min_value");
            node.maxValue = item.GetString("max_value");
            node.step = item.GetString("step");
            node.unit = item.GetString("unit");
            node.placeholder = item.GetString("placeholder");
            node.actionValue = item.GetString("action_value", "true");
            node.maxLength = static_cast<int>(item.GetNumber("max_length", 0.0));
            node.advanced = item.GetBool("advanced", false);
            node.disabled = item.GetBool("disabled", false);
            node.searchable = item.GetBool("searchable", false);
            node.allowReorder = item.GetBool("allow_reorder", false);
            node.colorAlpha = item.GetBool("color_alpha", true);
            node.collapsible = item.GetBool("collapsible", false);

            if (const JsonValue *options = item.Find("options"); options != nullptr && options->IsArray()) {
                for (const JsonValue &optionValue : options->Items()) {
                    V2Option option;
                    option.value = optionValue.GetString("value");
                    option.label = optionValue.GetString("label");
                    option.description = optionValue.GetString("description");
                    option.key = optionValue.GetString("key");
                    option.disabled = optionValue.GetBool("disabled", false);
                    if (const JsonValue *current = optionValue.Find("current_value");
                        current != nullptr && current->IsString()) {
                        option.currentValue = current->String();
                        option.hasCurrentValue = true;
                    }
                    node.options.push_back(std::move(option));
                }
            }
            node.visibleWhen = ParseConditions(item.At("visible_when"));
            node.enabledWhen = ParseConditions(item.At("enabled_when"));
            schema.nodes.push_back(std::move(node));
        }
    }

    schema.valid = true;
    out = std::move(schema);
    return true;
}

void Registry::Sync(bool includeModules) {
    SyncCommands();
    SyncButtons();
    if (includeModules) {
        SyncModules();
    }
}

void Registry::SyncCommands() {
    const std::uint64_t revision = pl::runtime::GetDrawCommandsRevision();
    if (!mDirty && revision == mDrawRevision) {
        return;
    }
    mDrawRevision = revision;

    std::vector<pl::runtime::InternalDrawCommand> sourceCommands;
    pl::runtime::GetDrawCommands(sourceCommands);
    mCommands.clear();
    mCommands.reserve(sourceCommands.size());
    for (const pl::runtime::InternalDrawCommand &item : sourceCommands) {
        HudCommand command;
        command.moduleId = item.module_id;
        command.type = item.type;
        command.x = item.x;
        command.y = item.y;
        command.w = item.w;
        command.h = item.h;
        command.x3 = item.x3;
        command.y3 = item.y3;
        command.color = item.color;
        command.size = item.size;
        command.text = item.text;
        command.fontId = item.font_id;
        command.imageId = item.image_id;
        mCommands.push_back(std::move(command));
    }

    std::vector<pl::runtime::InternalHudEditorElement> sourceElements;
    pl::runtime::GetHudEditorElements(sourceElements);
    mElements.clear();
    mElements.reserve(sourceElements.size());
    for (const pl::runtime::InternalHudEditorElement &item : sourceElements) {
        HudElement element;
        element.moduleId = item.module_id;
        element.elementId = item.element_id;
        element.displayName = item.display_name;
        element.positionKeyX = item.position_key_x;
        element.positionKeyY = item.position_key_y;
        element.snapGroup = item.snap_group;
        element.x = item.x;
        element.y = item.y;
        element.width = item.width;
        element.height = item.height;
        element.gridSize = item.grid_size;
        element.snapThreshold = item.snap_threshold;
        element.gridGap = item.grid_gap;
        element.snapFlags = item.snap_flags;
        mElements.push_back(std::move(element));
    }
}

void Registry::SyncButtons() {
    const int count = pl::runtime::GetRegisteredButtonCount();
    const auto now = std::chrono::steady_clock::now();
    if (!mDirty && count == mButtonCount && now - mButtonsUpdated < std::chrono::milliseconds(100)) {
        return;
    }
    mButtonsUpdated = now;
    mButtonCount = count;
    mButtons.clear();
    mButtons.reserve(static_cast<std::size_t>(std::max(count, 0)));
    for (int index = 0; index < count; ++index) {
        pl::runtime::RegisteredButton source;
        if (!pl::runtime::GetRegisteredButtonInfo(index, source)) {
            continue;
        }
        ButtonEntry entry;
        entry.id = source.button_id;
        entry.moduleId = source.module_id;
        entry.displayName = source.display_name;
        entry.modId = source.mod_id;
        entry.label = source.label;
        entry.androidKeyCode = source.android_key_code;
        entry.behavior = source.behavior;
        entry.defaultVisible = source.default_visible;
        entry.moduleEnabled = source.module_enabled;
        entry.stylePreset = source.style_preset;
        entry.normalBgColor = source.normal_bg_color;
        entry.activeBgColor = source.active_bg_color;
        entry.borderColor = source.border_color;
        entry.textColor = source.text_color;
        entry.activeTextColor = source.active_text_color;
        entry.widthScale = source.width_scale;
        entry.heightScale = source.height_scale;
        entry.iconFormat = source.icon_format;
        entry.hideLabelWhenIconPresent = source.hide_label_when_icon_present;
        entry.hasIcon = !source.icon_data.empty();
        const auto fingerprint = [](const std::vector<unsigned char> &bytes) {
            if (bytes.empty()) return std::size_t{0};
            return std::hash<std::string_view>{}({reinterpret_cast<const char *>(bytes.data()), bytes.size()});
        };
        entry.iconFingerprint = fingerprint(source.icon_data) ^ (fingerprint(source.active_icon_data) << 1);
        mButtons.push_back(std::move(entry));
    }
}

void Registry::SyncModules() {
    // 原生模组是否真的加载成功、是否注册出按键，只能靠这里的计数确认：
    // 模组数来自 PLMod_Load 期间的注册，按钮数来自模组声明的 HUD 按键。
    {
        static int lastModules = -1;
        static int lastButtons = -1;
        const int modules = pl::runtime::GetRegisteredModuleCount();
        const int buttons = pl::runtime::GetRegisteredButtonCount();
        if (modules != lastModules || buttons != lastButtons) {
            lastModules = modules;
            lastButtons = buttons;
            log::Info("panel registry synced (modules=%d, buttons=%d)", modules, buttons);
        }
    }
    std::vector<pl::runtime::RegisteredModule> source;
    pl::runtime::GetRegisteredModulesInfo(source);

    std::unordered_map<std::string, ModuleEntry> previous;
    previous.reserve(mModules.size());
    for (ModuleEntry &entry : mModules) {
        previous.emplace(entry.id, std::move(entry));
    }

    std::vector<ModuleEntry> next;
    next.reserve(source.size());
    for (const pl::runtime::RegisteredModule &item : source) {
        ModuleEntry entry;
        const auto existing = previous.find(item.module_id);
        if (existing != previous.end()) {
            entry = std::move(existing->second);
        }
        entry.id = item.module_id;
        entry.name = item.display_name;
        entry.description = item.description;
        entry.modId = item.mod_id;
        entry.enabled = item.enabled;
        entry.hideInHudEditor = item.hide_in_hud_editor;
        entry.builtin = item.mod_id.empty();

        entry.configs.clear();
        entry.configs.reserve(item.configs.size());
        for (const auto &config : item.configs) {
            V1Config copy;
            copy.key = config.key;
            copy.displayName = config.display_name;
            copy.type = config.type;
            copy.defaultValue = config.default_value;
            copy.minValue = config.min_value;
            copy.maxValue = config.max_value;
            copy.currentValue = config.current_value;
            copy.dependsOn = config.depends_on;
            entry.values[copy.key] = copy.currentValue;
            entry.configs.push_back(std::move(copy));
        }

        if (item.config_schema_revision != 0 && item.config_schema_revision != entry.schemaRevision) {
            std::string json;
            if (pl::runtime::GetRegisteredModuleConfigSchema(item.module_id, json)) {
                ApplySchema(entry, json);
                entry.schemaRevision = item.config_schema_revision;
            }
        } else if (item.config_schema_revision == 0) {
            entry.hasSchema = false;
            entry.schema = V2Schema{};
            entry.schemaRevision = 0;
        }
        next.push_back(std::move(entry));
    }
    mModules = std::move(next);
}

void Registry::ApplySchema(ModuleEntry &module, const std::string &json) {
    V2Schema schema;
    if (!ParseV2Schema(json, schema)) {
        module.hasSchema = false;
        return;
    }
    module.schema = std::move(schema);
    module.hasSchema = true;

    // A changed revision can include updates made in the mod itself. Only
    // explicit current values replace the panel cache, not default values.
    for (const V2Node &node : module.schema.nodes) {
        if (!node.key.empty() && node.hasCurrentValue) {
            module.values[node.key] = node.currentValue;
        }
        for (const V2Option &option : node.options) {
            const std::string optionKey = option.key.empty() ? option.value : option.key;
            if (!optionKey.empty() && option.hasCurrentValue) {
                module.values[optionKey] = option.currentValue;
            }
        }
    }
}

ModuleEntry *Registry::FindModule(const std::string &id) {
    for (ModuleEntry &entry : mModules) {
        if (entry.id == id) {
            return &entry;
        }
    }
    return nullptr;
}

bool Registry::SetModuleEnabled(const std::string &moduleId, bool enabled) {
    pl::runtime::RegisteredModule info;
    const int beforeCount = pl::runtime::GetRegisteredModuleCount();
    bool found = false;
    for (int index = 0; index < beforeCount; ++index) {
        if (!pl::runtime::GetRegisteredModuleInfo(index, info) || info.module_id != moduleId) continue;
        found = true;
        if (info.enabled != enabled) pl::runtime::ToggleRegisteredModule(moduleId.c_str(), enabled);
        break;
    }
    if (!found) return false;
    // The bridge reports no failure, so re-read the registry and let the caller
    // roll the UI back when a module refused the change.
    bool applied = false;
    const int count = pl::runtime::GetRegisteredModuleCount();
    for (int index = 0; index < count; ++index) {
        if (pl::runtime::GetRegisteredModuleInfo(index, info) && info.module_id == moduleId) {
            applied = info.enabled;
            break;
        }
    }
    if (ModuleEntry *entry = FindModule(moduleId)) {
        entry->enabled = applied;
    }
    Invalidate();
    return applied;
}

bool Registry::CanSaveHudPosition(const std::string &moduleId) const {
    // SetRegisteredModuleConfig is void and silently ignores missing callbacks.
    // Position keys need not appear in the public settings schema.
    pl::runtime::RegisteredModule module;
    const int count = pl::runtime::GetRegisteredModuleCount();
    for (int index = 0; index < count; ++index) {
        if (pl::runtime::GetRegisteredModuleInfo(index, module) && module.module_id == moduleId) {
            return static_cast<bool>(module.on_config_changed);
        }
    }
    return false;
}

void Registry::SetConfig(const std::string &moduleId, const std::string &key, const std::string &value) {
    pl::runtime::SetRegisteredModuleConfig(moduleId.c_str(), key.c_str(), value.c_str());
    if (ModuleEntry *entry = FindModule(moduleId)) {
        entry->values[key] = value;
        for (V1Config &config : entry->configs) {
            if (config.key == key) {
                config.currentValue = value;
            }
        }
    }
}

std::string Registry::ValueOf(const ModuleEntry &module, const std::string &key) const {
    const auto cached = module.values.find(key);
    if (cached != module.values.end()) {
        return cached->second;
    }
    for (const V1Config &config : module.configs) {
        if (config.key == key) {
            return config.currentValue.empty() ? config.defaultValue : config.currentValue;
        }
    }
    if (module.hasSchema) {
        for (const V2Node &node : module.schema.nodes) {
            if (node.key == key) {
                return node.hasCurrentValue ? node.currentValue : node.defaultValue;
            }
            for (const V2Option &option : node.options) {
                const std::string optionKey = option.key.empty() ? option.value : option.key;
                if (optionKey == key) {
                    return option.hasCurrentValue ? option.currentValue : option.value;
                }
            }
        }
    }
    return {};
}

bool Registry::HasConfig(const ModuleEntry &module) const {
    return !module.configs.empty() || (module.hasSchema && !module.schema.nodes.empty());
}

void Registry::DispatchButton(const std::string &buttonId, pl::modmenu::ButtonEvent event, float value) {
    pl::runtime::DispatchRegisteredButtonEvent(buttonId.c_str(), event, value);
}

bool Registry::ButtonIconBytes(const std::string &buttonId, int size, bool active, std::vector<unsigned char> &out) const {
    return pl::runtime::GetRegisteredButtonIconBytes(buttonId.c_str(), size, size, active, out);
}

bool Registry::RegisteredImage(const std::string &imageId, std::vector<unsigned char> &out, int &width,
                               int &height) const {
    return pl::runtime::GetRegisteredImageBytes(imageId.c_str(), out, width, height);
}

bool Registry::RegisteredFont(const std::string &fontId, std::vector<unsigned char> &out) const {
    return pl::runtime::GetRegisteredFontBytes(fontId.c_str(), out);
}

void Registry::ReportLoadFailure(const std::string &modId, const std::string &reason) {
    for (LoadFailure &failure : mLoadFailures) {
        if (failure.modId == modId) {
            failure.reason = reason;
            return;
        }
    }
    mLoadFailures.push_back(LoadFailure{modId, reason});
}

void Registry::ClearLoadFailures() { mLoadFailures.clear(); }

void Registry::Invalidate() {
    mDirty = true;
    SyncCommands();
    SyncButtons();
    mDirty = false;
}

} // namespace copper::panel
