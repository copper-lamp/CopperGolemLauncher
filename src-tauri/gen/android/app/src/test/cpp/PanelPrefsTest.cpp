#include "PanelPrefs.h"

#include <cassert>
#include <filesystem>
#include <fstream>

namespace copper::panel::log {
void Warn(const char *, ...) {}
}

int main(int argc, char **argv) {
    using namespace copper::panel;
    namespace fs = std::filesystem;
    assert(argc == 2);
    const fs::path root = argv[1];
    fs::create_directories(root);
    const auto legacy = (root / "legacy.json").string();
    const auto current = (root / "first.json").string();
    const auto second = (root / "second.json").string();
    std::ofstream(legacy) << R"({"enabled":false,"width":68,"glass_blur":100})";
    PrefsStore store;
    store.Start(current, legacy, "");
    auto prefs = store.Load();
    assert(prefs.width == 68 && prefs.showFloatingEntry);
    prefs.width = 77;
    prefs.buttonPositions["mod:button"] = {157.5f, 392.25f};
    prefs.showFloatingEntry = false;
    store.Store(prefs);
    assert(store.FlushNow());
    // A subsequent explicit save must replace the prior file, not only update RAM.
    prefs.buttonPositions["mod:button"] = {18.5f, 87.25f};
    store.Store(prefs);
    assert(store.FlushNow());
    store.Stop();
    store.Start(current, legacy, "");
    assert((store.Load().buttonPositions.at("mod:button") == Vec2{18.5f, 87.25f}));
    store.Stop();
    store.Start(second, legacy, "");
    assert(store.Load().width == 68);
    store.FlushNow();
    store.Stop();
    store.Start(current, legacy, "reset-a");
    prefs = store.Load();
    assert(prefs.width == PanelPrefs{}.width && prefs.showFloatingEntry);
    prefs.width = 82;
    store.Store(prefs);
    store.FlushNow();
    store.Stop();
    store.Start(current, legacy, "reset-a");
    assert(store.Load().width == 82);
    assert(store.Load().appliedResetId == "reset-a");
    store.Stop();
    store.Start(current, legacy, "reset-b");
    assert(store.Load().width == PanelPrefs{}.width);
    assert(store.FlushNow());
    store.Stop();

    // Force an open failure without depending on the current account’s permissions.
    const auto blocked = root / "missing";
    prefs.buttonPositions["mod:button"] = {18.5f, 87.25f};
    store.Start((blocked / "prefs.json").string(), "", "");
    store.Store(prefs);
    assert(!store.FlushNow());
    assert(!store.FlushNow());
    fs::create_directories(blocked);
    store.Store(prefs);
    assert(store.FlushNow());
    store.Stop();
    store.Start((blocked / "prefs.json").string(), "", "");
    assert((store.Load().buttonPositions.at("mod:button") == Vec2{18.5f, 87.25f}));
    store.Stop();
}
