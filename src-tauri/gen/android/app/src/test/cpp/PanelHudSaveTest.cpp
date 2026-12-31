#include "PanelHudSave.h"

#include <cassert>
#include <filesystem>
#include <tuple>

using namespace copper::panel;

namespace copper::panel::log {
void Warn(const char *, ...) {}
}

struct ButtonSink {
    PanelPrefs &prefs;
    void SetCompatPosition(const std::string &id, Vec2 at) { prefs.buttonPositions[id] = at; }
};

struct ModuleSink {
    bool registered = true;
    std::vector<std::tuple<std::string, std::string, std::string>> calls;
    bool CanSaveHudPosition(const std::string &id) const { return registered && id == "armor"; }
    void SetConfig(const std::string &id, const std::string &key, const std::string &value) {
        calls.emplace_back(id, key, value);
    }
};

int main(int argc, char **argv) {
    assert(argc == 2);
    namespace fs = std::filesystem;
    const fs::path root = argv[1];
    const auto path = (root / "preferences.json").string();
    assert(!fs::exists(root));
    assert(HudPositionChanged({0, 0}, {0, 0.5f}));
    assert(!HudPositionChanged({0, 0}, {0.4f, 0}));
    PanelPrefs prefs;
    prefs.buttonPositions["toggle"] = {80, 44};
    PrefsStore store;
    store.Start(path, "", "");
    ButtonSink hud{prefs};
    ModuleSink registry;
    HudSave save;
    assert(save.Empty());
    save.Button("toggle", {0, 0});
    save.Button("zoom", {201.5f, 39});
    save.Element("armor", "hudHelmetPosX", "hudHelmetPosY", {142.25f, 92.5f});
    registry.registered = false;
    assert(!save.Commit(prefs, &store, hud, registry));
    assert(store.Load().buttonPositions.empty() && registry.calls.empty());
    registry.registered = true;
    assert(!save.Commit(prefs, &store, hud, registry));
    assert(registry.calls.empty());
    assert(store.Load().buttonPositions == prefs.buttonPositions);
    assert(prefs.buttonPositions.size() == 1 && prefs.buttonPositions.at("toggle") == Vec2(80, 44));
    fs::create_directories(root);
    assert(save.Commit(prefs, &store, hud, registry));
    store.Stop();
    store.Start(path, "", "");
    assert(store.Load().buttonPositions == prefs.buttonPositions);
    store.Stop();
    assert(prefs.buttonPositions.at("toggle") == Vec2(0, 0));
    assert(prefs.buttonPositions.at("zoom") == Vec2(201.5f, 39));
    assert(registry.calls.size() == 2);
    assert(registry.calls[0] == std::make_tuple("armor", "hudHelmetPosX", "142.25"));
    assert(registry.calls[1] == std::make_tuple("armor", "hudHelmetPosY", "92.5"));
    HudSave modOnly;
    modOnly.Element("armor", "hudPosX", "hudPosY", {0, 850});
    assert(modOnly.Commit(prefs, &store, hud, registry));
    assert(registry.calls.size() == 4);
    assert(registry.calls[2] == std::make_tuple("armor", "hudPosX", "0"));
    assert(registry.calls[3] == std::make_tuple("armor", "hudPosY", "850"));
}
