// Mirror of the upstream Mod Menu registry.
//
// The panel never touches the upstream registry directly from views: it pulls a
// snapshot (modules, buttons, draw commands, HUD editor elements, V2 schemas)
// into plain structs, keeps the per-module value map that the upstream bridge
// does not track for V2 keys, and exposes the write paths (toggle / config /
// button events) so a view only deals with panel types.

#pragma once

#include <cstdint>
#include <chrono>
#include <map>
#include <string>
#include <vector>

#include "PanelTypes.h"
#include "pl/ModMenu.hpp"

namespace copper::panel {

struct V1Config {
    std::string key;
    std::string displayName;
    pl::modmenu::ConfigType type = pl::modmenu::ConfigType::Toggle;
    std::string defaultValue;
    std::string minValue;
    std::string maxValue;
    std::string currentValue;
    std::string dependsOn;
};

enum class V2ControlType {
    Toggle,
    SliderInt,
    SliderFloat,
    RangeSlider,
    Choice,
    MultiChoice,
    ToggleGroup,
    OrderedList,
    Color,
    Keybind,
    Text,
    MultilineText,
    Button,
    Info,
    Section,
};

enum class V2ChoiceStyle { Auto, Radio, Segmented, Dropdown, Chips, Checklist };

enum class V2ConditionOp { Equals, NotEquals, Truthy, Falsy, Contains };

struct V2Option {
    std::string value;
    std::string label;
    std::string description;
    std::string key;
    bool disabled = false;
    bool hasCurrentValue = false;
    std::string currentValue;
};

struct V2Condition {
    std::string key;
    V2ConditionOp op = V2ConditionOp::Equals;
    std::string value;
};

struct V2Node {
    std::string id;
    std::string key;
    std::string category;
    std::string title;
    std::string description;
    std::string section;
    V2ControlType type = V2ControlType::Info;
    V2ChoiceStyle style = V2ChoiceStyle::Auto;
    std::string defaultValue;
    std::string currentValue;
    bool hasCurrentValue = false;
    std::string minValue;
    std::string maxValue;
    std::string step;
    std::string unit;
    std::string placeholder;
    std::string actionValue{"true"};
    int maxLength = 0;
    bool advanced = false;
    bool disabled = false;
    bool searchable = false;
    bool allowReorder = false;
    bool colorAlpha = true;
    bool collapsible = false;
    std::vector<V2Option> options;
    std::vector<V2Condition> visibleWhen;
    std::vector<V2Condition> enabledWhen;
};

struct V2Category {
    std::string id;
    std::string title;
    std::string description;
};

struct V2Schema {
    bool valid = false;
    int version = 0;
    std::string defaultCategory;
    std::vector<V2Category> categories;
    std::vector<V2Node> nodes;
};

struct ModuleEntry {
    std::string id;
    std::string name;
    std::string description;
    std::string modId;
    bool enabled = false;
    bool hideInHudEditor = false;
    /** Built-in modules are the ones without an owning mod id. */
    bool builtin = false;
    std::vector<V1Config> configs;
    bool hasSchema = false;
    std::uint64_t schemaRevision = 0;
    V2Schema schema;
    /** Panel-side value map: V1 current values plus V2 keys the bridge cannot track. */
    std::map<std::string, std::string> values;
};

struct LoadFailure {
    std::string modId;
    std::string reason;
};

struct ButtonEntry {
    std::string id;
    std::string moduleId;
    std::string displayName;
    std::string modId;
    std::string label;
    int androidKeyCode = 0;
    pl::modmenu::ButtonBehavior behavior = pl::modmenu::ButtonBehavior::Click;
    bool defaultVisible = true;
    bool moduleEnabled = true;
    pl::modmenu::ButtonStylePreset stylePreset = pl::modmenu::ButtonStylePreset::Keycap;
    std::uint32_t normalBgColor = 0;
    std::uint32_t activeBgColor = 0;
    std::uint32_t borderColor = 0;
    std::uint32_t textColor = 0;
    std::uint32_t activeTextColor = 0;
    float widthScale = 0.0f;
    float heightScale = 1.0f;
    pl::modmenu::ButtonIconFormat iconFormat = pl::modmenu::ButtonIconFormat::Auto;
    bool hideLabelWhenIconPresent = true;
    bool hasIcon = false;
    std::size_t iconFingerprint = 0;
};

struct HudCommand {
    std::string moduleId;
    pl::modmenu::DrawCommandType type = pl::modmenu::DrawCommandType::Text;
    float x = 0.0f;
    float y = 0.0f;
    float w = 0.0f;
    float h = 0.0f;
    float x3 = 0.0f;
    float y3 = 0.0f;
    std::uint32_t color = 0;
    float size = 0.0f;
    std::string text;
    std::string fontId;
    std::string imageId;
};

struct HudElement {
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
};

class Registry {
public:
    /** Refreshes the mirror. Modules are only pulled when [includeModules] is set. */
    void Sync(bool includeModules);

    [[nodiscard]] const std::vector<ModuleEntry> &Modules() const { return mModules; }
    [[nodiscard]] ModuleEntry *FindModule(const std::string &id);
    [[nodiscard]] const std::vector<ButtonEntry> &Buttons() const { return mButtons; }
    [[nodiscard]] const std::vector<HudCommand> &Commands() const { return mCommands; }
    [[nodiscard]] const std::vector<HudElement> &Elements() const { return mElements; }
    [[nodiscard]] const std::vector<LoadFailure> &LoadFailures() const { return mLoadFailures; }
    [[nodiscard]] std::uint64_t DrawRevision() const { return mDrawRevision; }
    [[nodiscard]] bool HasHudContent() const { return !mCommands.empty() || !mButtons.empty(); }

    /** Applies a toggle and returns the state the registry ended up with. */
    bool SetModuleEnabled(const std::string &moduleId, bool enabled);
    void SetConfig(const std::string &moduleId, const std::string &key, const std::string &value);
    /** The bulk module snapshot omits callbacks; check the live registration before saving HUD positions. */
    [[nodiscard]] bool CanSaveHudPosition(const std::string &moduleId) const;
    /** Value lookup with the documented fallback chain. */
    [[nodiscard]] std::string ValueOf(const ModuleEntry &module, const std::string &key) const;
    [[nodiscard]] bool HasConfig(const ModuleEntry &module) const;

    void DispatchButton(const std::string &buttonId, pl::modmenu::ButtonEvent event, float value);
    /** Fetches icon bytes for a registered button (already SVG-rendered when needed). */
    bool ButtonIconBytes(const std::string &buttonId, int size, bool active, std::vector<unsigned char> &out) const;
    bool RegisteredImage(const std::string &imageId, std::vector<unsigned char> &out, int &width, int &height) const;
    bool RegisteredFont(const std::string &fontId, std::vector<unsigned char> &out) const;

    void ReportLoadFailure(const std::string &modId, const std::string &reason);
    void ClearLoadFailures();

    /** Forces the next [Sync] to rebuild buttons and draw commands. */
    void Invalidate();

private:
    void SyncModules();
    void SyncButtons();
    void SyncCommands();
    void ApplySchema(ModuleEntry &module, const std::string &json);

    std::vector<ModuleEntry> mModules;
    std::vector<ButtonEntry> mButtons;
    std::vector<HudCommand> mCommands;
    std::vector<HudElement> mElements;
    std::vector<LoadFailure> mLoadFailures;
    std::uint64_t mDrawRevision = 0;
    int mButtonCount = -1;
    std::chrono::steady_clock::time_point mButtonsUpdated{};
    bool mDirty = true;
};

/** Parses a V2 schema document; exported for the host-side self test. */
bool ParseV2Schema(const std::string &json, V2Schema &out);

} // namespace copper::panel
