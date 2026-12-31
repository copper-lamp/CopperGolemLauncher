// One explicit HUD save. Keep the live layout untouched until the instance
// preferences have been replaced; mod callbacks cannot be rolled back.
#pragma once

#include "PanelPrefs.h"

#include <cmath>
#include <map>
#include <string>
#include <vector>

namespace copper::panel {

inline bool HudPositionChanged(Vec2 before, Vec2 after) {
    // Half-pixel positions are common when centering an odd-sized button.
    return std::fabs(before.x - after.x) >= 0.5f || std::fabs(before.y - after.y) >= 0.5f;
}

class HudSave {
public:
    void Button(const std::string &id, Vec2 position) { mButtons[id] = position; }

    void Element(const std::string &module, const std::string &keyX, const std::string &keyY, Vec2 position) {
        mElements.push_back({module, keyX, keyY, position});
    }

    template<class Hud, class Modules>
    bool Commit(const PanelPrefs &prefs, PrefsStore *store, Hud &hud, Modules &registry) const {
        for (const auto &element : mElements) {
            if (element.keyX.empty() || element.keyY.empty() || element.keyX == element.keyY ||
                !registry.CanSaveHudPosition(element.module)) return false;
        }
        if (!mButtons.empty()) {
            if (!store) return false;
            PanelPrefs staged = prefs;
            for (const auto &[id, position] : mButtons) staged.buttonPositions[id] = position;
            store->Store(staged);
            if (!store->FlushNow()) {
                // A later settings write or shutdown must not publish the failed edit.
                store->Store(prefs);
                return false;
            }
            for (const auto &[id, position] : mButtons) hud.SetCompatPosition(id, position);
        }
        // The SDK specifies surface pixels, not dp or normalized fractions. Keys
        // may be private to the mod and absent from its public config schema.
        for (const auto &element : mElements) {
            registry.SetConfig(element.module, element.keyX, FormatFloat(element.position.x));
            registry.SetConfig(element.module, element.keyY, FormatFloat(element.position.y));
        }
        return true;
    }

    [[nodiscard]] bool Empty() const { return mButtons.empty() && mElements.empty(); }

private:
    struct ElementWrite {
        std::string module, keyX, keyY;
        Vec2 position;
    };
    std::map<std::string, Vec2> mButtons;
    std::vector<ElementWrite> mElements;
};

} // namespace copper::panel
